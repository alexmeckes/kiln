//! Native CPU horde-scale benchmark: N moving sprites under
//! `ValidationPolicy::Full` and `ValidationPolicy::Periodic { every: 300 }`.
//!
//! Run in release mode:
//! - Entity mode (default):
//!   `cargo run --release -p engine_features --example horde_bench --locked -j2`
//! - Entities + `SpriteBatches2d` comparison table:
//!   `cargo run --release -p engine_features --example horde_bench --locked -j2 -- --mode both --table`
//!
//! Measures simulation, validation, presentation maintenance, and 2-tick batch
//! interpolation CPU work only; excludes GPU submission, windowing, and browser
//! frame pacing.

use engine_core::{
    EngineBuilder, EngineWorld, EntityHandle, InputState, PresentationMode, SpriteBatch2d,
    SpriteBatches2d, SpriteBlend, SpriteInstance2d, SystemDescriptor, TickContext, Transform,
    ValidationPolicy, interpolate_sprite_batches_validated_into,
};
use engine_features::{FeaturesPlugin, SpatialHash2d};
use engine_model::{EntityDef, MAX_2D_QUADS, MAX_ENTITIES, Scene, Sprite};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, hint::black_box, sync::OnceLock, time::Instant};

const DEFAULT_ENTITY_COUNTS: &[usize] = &[500, 2_000, 4_000];
const DEFAULT_BATCH_COUNTS: &[usize] = &[500, 2_000, 4_000, 16_000, 65_000];
const DEFAULT_WARMUP_TICKS: u32 = 60;
const DEFAULT_MEASURED_TICKS: u32 = 300;
const PERIODIC_EVERY: u32 = 300;
const HORDE_CLOCK_RESOURCE: &str = "bench.horde_clock@1";
const ARENA_HALF_EXTENT: f32 = 50.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BenchMode {
    Entities,
    Batches,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntityAccessMode {
    Accessor,
    Uuid,
    Both,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct HordeClock {
    entity_count: u32,
    steps: u64,
}

struct BenchConfig {
    mode: BenchMode,
    entity_access: EntityAccessMode,
    entity_counts: Vec<usize>,
    batch_counts: Vec<usize>,
    warmup_ticks: u32,
    measured_ticks: u32,
    spatial: bool,
    table: bool,
}

#[derive(Clone, Copy, Debug)]
struct Stats {
    median_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}

impl Stats {
    fn from_samples(samples: &mut [f64]) -> Self {
        samples.sort_by(f64::total_cmp);
        let len = samples.len();
        let median_ms = nearest_rank(samples, 0.50);
        let p95_ms = nearest_rank(samples, 0.95);
        let max_ms = samples[len - 1];
        Self {
            median_ms,
            p95_ms,
            max_ms,
        }
    }

    fn to_json(self) -> Value {
        json!({
            "median_ms": round4(self.median_ms),
            "p95_ms": round4(self.p95_ms),
            "max_ms": round4(self.max_ms),
        })
    }
}

fn nearest_rank(sorted: &[f64], percentile: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    let rank = ((sorted.len() as f64) * percentile).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn round4(value: f64) -> f64 {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn entity_ids() -> &'static [String] {
    static IDS: OnceLock<Vec<String>> = OnceLock::new();
    IDS.get_or_init(|| {
        (0..MAX_ENTITIES)
            .map(|index| format!("99000000-0000-4000-8000-{index:012}"))
            .collect()
    })
}

fn build_scene(count: usize) -> Scene {
    let ids = entity_ids();
    let texture = "a".repeat(64);
    let mut entities = BTreeMap::new();
    let columns = 64_usize;
    for (index, id) in ids.iter().take(count).enumerate() {
        let col = (index % columns) as f32;
        let row = (index / columns) as f32;
        let transform = Transform {
            translation: [
                (col - 31.5) * 1.25,
                (row - 31.5) * 1.25,
                (index as f32) * 0.0001,
            ],
            ..Transform::default()
        };
        let sprite = Sprite {
            texture: texture.clone(),
            size: [1.0, 1.0],
            ..Sprite::default()
        };
        entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Horde sprite {index}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(transform).expect("transform json"),
                    ),
                    (
                        "engine.sprite@1".into(),
                        serde_json::to_value(sprite).expect("sprite json"),
                    ),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "99000000-0000-4000-9000-000000000001".into(),
        label: format!("Horde benchmark ({count} moving sprites)"),
        entities,
    }
}

fn build_empty_scene(count: usize) -> Scene {
    Scene {
        schema_version: 1,
        id: "99000000-0000-4000-9000-000000000002".into(),
        label: format!("Horde batch benchmark ({count} moving sprite instances)"),
        entities: BTreeMap::new(),
    }
}

fn step_position(index: usize, step: u64, dt: f32, x: f32, y: f32) -> (f32, f32) {
    let flip = if (step / 120).is_multiple_of(2) {
        1.0_f32
    } else {
        -1.0_f32
    };
    let vx = (1.5 + ((index % 17) as f32) * 0.25) * flip;
    let vy =
        (1.25 + ((index % 13) as f32) * 0.2) * if index.is_multiple_of(2) { flip } else { -flip };
    let mut nx = x + vx * dt;
    let mut ny = y + vy * dt;
    if nx > ARENA_HALF_EXTENT {
        nx -= 2.0 * ARENA_HALF_EXTENT;
    } else if nx < -ARENA_HALF_EXTENT {
        nx += 2.0 * ARENA_HALF_EXTENT;
    }
    if ny > ARENA_HALF_EXTENT {
        ny -= 2.0 * ARENA_HALF_EXTENT;
    } else if ny < -ARENA_HALF_EXTENT {
        ny += 2.0 * ARENA_HALF_EXTENT;
    }
    (nx, ny)
}

thread_local! {
    static HORDE_HANDLES: RefCell<(u64, u64, usize, Vec<EntityHandle>)> =
        const { RefCell::new((0, 0, 0, Vec::new())) };
}

fn horde_move_accessor(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let (count, step) = {
        let clock = world
            .resource_mut::<HordeClock>()
            .ok_or("Missing bench.horde_clock@1 resource")?;
        clock.steps = clock.steps.saturating_add(1);
        (clock.entity_count as usize, clock.steps)
    };
    let dt = context.dt;
    let instance_id = world.world_instance_id();
    let topo_epoch = world.topology_epoch();
    HORDE_HANDLES.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.0 != instance_id || cache.1 != topo_epoch || cache.2 != count {
            let ids = entity_ids();
            cache.3.clear();
            cache.3.reserve(count);
            for id in ids.iter().take(count) {
                let handle = world
                    .entity_handle(id)
                    .ok_or_else(|| format!("Missing entity handle for horde sprite {id}"))?;
                cache.3.push(handle);
            }
            cache.0 = instance_id;
            cache.1 = topo_epoch;
            cache.2 = count;
        }
        let mut accessor = world.component_write_accessor::<Transform>();
        for (index, &handle) in cache.3.iter().enumerate() {
            let transform = accessor
                .get_mut(handle)
                .ok_or_else(|| format!("Missing Transform on horde sprite {index}"))?;
            let (nx, ny) = step_position(
                index,
                step,
                dt,
                transform.translation[0],
                transform.translation[1],
            );
            transform.translation[0] = nx;
            transform.translation[1] = ny;
        }
        Ok(())
    })
}

fn horde_move_uuid(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let (count, step) = {
        let clock = world
            .resource_mut::<HordeClock>()
            .ok_or("Missing bench.horde_clock@1 resource")?;
        clock.steps = clock.steps.saturating_add(1);
        (clock.entity_count as usize, clock.steps)
    };
    let ids = entity_ids();
    let dt = context.dt;
    for (index, id) in ids.iter().take(count).enumerate() {
        let transform = world
            .get_mut::<Transform>(id)
            .ok_or_else(|| format!("Missing Transform on horde sprite {id}"))?;
        let (nx, ny) = step_position(
            index,
            step,
            dt,
            transform.translation[0],
            transform.translation[1],
        );
        transform.translation[0] = nx;
        transform.translation[1] = ny;
    }
    Ok(())
}

fn horde_move_batches(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let (count, step) = {
        let clock = world
            .resource_mut::<HordeClock>()
            .ok_or("Missing bench.horde_clock@1 resource")?;
        clock.steps = clock.steps.saturating_add(1);
        (clock.entity_count as usize, clock.steps)
    };
    let dt = context.dt;
    let batches = world
        .sprite_batches_mut()
        .ok_or("SpriteBatches2d resource not enabled")?;
    if batches.batches.is_empty() {
        let texture = "a".repeat(64);
        let mut instances = Vec::with_capacity(count);
        let columns = 256_usize;
        for index in 0..count {
            let col = (index % columns) as f32;
            let row = (index / columns) as f32;
            instances.push(SpriteInstance2d {
                id: (index as u32) + 1,
                position: [
                    ((col - 127.5) * 0.35).clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT),
                    ((row - 127.5) * 0.35).clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT),
                    (index as f32) * 0.00001,
                ],
                size: [1.0, 1.0],
                ..SpriteInstance2d::default()
            });
        }
        batches.batches.push(SpriteBatch2d {
            texture,
            filter: "nearest".into(),
            layer: 0,
            blend: SpriteBlend::Alpha,
            instances,
        });
    }
    let batch = &mut batches.batches[0];
    for (index, instance) in batch.instances.iter_mut().enumerate() {
        let (nx, ny) = step_position(index, step, dt, instance.position[0], instance.position[1]);
        instance.position[0] = nx;
        instance.position[1] = ny;
    }
    Ok(())
}

fn phase_duration(phases: &[engine_core::ProfileSample], name: &str) -> f64 {
    phases
        .iter()
        .filter(|sample| sample.name == name)
        .map(|sample| sample.duration_ms)
        .sum()
}

struct CaseReport {
    entities: usize,
    access_label: &'static str,
    policy_label: &'static str,
    validation_policy: ValidationPolicy,
    tick: Stats,
    systems: Stats,
    validation: Stats,
    component_validation_median_ms: f64,
    world_validation_only_median_ms: f64,
    restore_validation_median_ms: f64,
    presentation: Stats,
    other: Stats,
    full_steps: u64,
    partial_steps: u64,
    presentation_rows: usize,
    dirty_rows_last_step: usize,
    transform_patched_last_step: usize,
    full_rebuilt_last_step: usize,
    modifiers_run_last_step: usize,
    presentation_full_passes: u64,
    final_state_hash: String,
    matches_full_state: bool,
}

impl CaseReport {
    fn to_json(&self) -> Value {
        json!({
            "entities": self.entities,
            "access_mode": self.access_label,
            "policy_label": self.policy_label,
            "validation_policy": self.validation_policy,
            "tick_ms": self.tick.to_json(),
            "phases_ms": {
                "systems": self.systems.to_json(),
                "world_validation": self.validation.to_json(),
                "presentation": self.presentation.to_json(),
                "other": self.other.to_json(),
                "validation_breakdown_median_ms": {
                    "component_validation": round4(self.component_validation_median_ms),
                    "world_validation": round4(self.world_validation_only_median_ms),
                    "restore_validation": round4(self.restore_validation_median_ms),
                },
            },
            "validation_receipt": {
                "full_steps": self.full_steps,
                "partial_steps": self.partial_steps,
            },
            "presentation_receipt": {
                "mode": PresentationMode::DirtyRows,
                "rows": self.presentation_rows,
                "dirty_rows_last_step": self.dirty_rows_last_step,
                "transform_patched_last_step": self.transform_patched_last_step,
                "full_rebuilt_last_step": self.full_rebuilt_last_step,
                "modifiers_run_last_step": self.modifiers_run_last_step,
                "full_passes": self.presentation_full_passes,
            },
            "final_state_hash": self.final_state_hash,
            "matches_full_state": self.matches_full_state,
        })
    }
}

struct BatchCaseReport {
    sprites: usize,
    policy_label: &'static str,
    validation_policy: ValidationPolicy,
    tick: Stats,
    systems: Stats,
    validation: Stats,
    presentation: Stats,
    other: Stats,
    interpolate_half: Stats,
    full_steps: u64,
    partial_steps: u64,
    final_state_hash: String,
}

impl BatchCaseReport {
    fn to_json(&self) -> Value {
        json!({
            "sprites": self.sprites,
            "policy_label": self.policy_label,
            "validation_policy": self.validation_policy,
            "tick_ms": self.tick.to_json(),
            "phases_ms": {
                "systems": self.systems.to_json(),
                "world_validation": self.validation.to_json(),
                "presentation": self.presentation.to_json(),
                "other": self.other.to_json(),
            },
            "interpolate_alpha_0_5_ms": self.interpolate_half.to_json(),
            "validation_receipt": {
                "full_steps": self.full_steps,
                "partial_steps": self.partial_steps,
            },
            "final_state_hash": self.final_state_hash,
        })
    }
}

fn run_entity_case(
    count: usize,
    policy: ValidationPolicy,
    policy_label: &'static str,
    use_accessor: bool,
    warmup_ticks: u32,
    measured_ticks: u32,
) -> Result<CaseReport, String> {
    let access_label = if use_accessor {
        "component_write_accessor"
    } else {
        "uuid_get_mut"
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.register_resource(
        HORDE_CLOCK_RESOURCE,
        HordeClock {
            entity_count: count as u32,
            steps: 0,
        },
        |clock| {
            if (clock.entity_count as usize) <= MAX_ENTITIES && clock.steps <= engine_core::MAX_TICK
            {
                Ok(())
            } else {
                Err("Invalid bench.horde_clock@1 state".into())
            }
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("bench.horde_move")
            .writes(HORDE_CLOCK_RESOURCE)
            .writes("engine.transform3d@1"),
        if use_accessor {
            horde_move_accessor
        } else {
            horde_move_uuid
        },
    )?;

    let scene = build_scene(count);
    let mut engine = builder.build(scene, 7)?;
    engine.set_presentation_mode(PresentationMode::DirtyRows);
    engine.set_validation_policy(policy)?;

    for _ in 0..warmup_ticks {
        engine.step(InputState::default())?;
    }

    let origin = Instant::now();
    let mut now_ms = || origin.elapsed().as_secs_f64() * 1000.0;

    let capacity = measured_ticks as usize;
    let mut tick_samples = Vec::with_capacity(capacity);
    let mut system_samples = Vec::with_capacity(capacity);
    let mut validation_samples = Vec::with_capacity(capacity);
    let mut component_val_samples = Vec::with_capacity(capacity);
    let mut world_val_only_samples = Vec::with_capacity(capacity);
    let mut restore_val_samples = Vec::with_capacity(capacity);
    let mut presentation_samples = Vec::with_capacity(capacity);
    let mut other_samples = Vec::with_capacity(capacity);

    for _ in 0..measured_ticks {
        let (result, profile) = engine.step_profiled(InputState::default(), &mut now_ms);
        result?;
        if !profile.clock_valid {
            return Err(format!(
                "Non-monotonic profiler clock on N={count} ({policy_label})"
            ));
        }
        let systems_ms: f64 = profile
            .systems
            .iter()
            .map(|sample| sample.duration_ms)
            .sum();
        let component_val_ms = phase_duration(&profile.phases, "component_validation");
        let world_val_only_ms = phase_duration(&profile.phases, "world_validation");
        let restore_val_ms = phase_duration(&profile.phases, "restore_validation");
        let validation_ms = component_val_ms + world_val_only_ms + restore_val_ms;
        let presentation_ms = phase_duration(&profile.phases, "presentation");
        let other_ms = (profile.total_ms - systems_ms - validation_ms - presentation_ms).max(0.0);

        tick_samples.push(profile.total_ms);
        system_samples.push(systems_ms);
        validation_samples.push(validation_ms);
        component_val_samples.push(component_val_ms);
        world_val_only_samples.push(world_val_only_ms);
        restore_val_samples.push(restore_val_ms);
        presentation_samples.push(presentation_ms);
        other_samples.push(other_ms);
    }

    let validation_receipt = engine.validation_receipt();
    let presentation_receipt = engine.presentation_receipt();
    let final_state_hash = engine.state_hash()?;

    Ok(CaseReport {
        entities: count,
        access_label,
        policy_label,
        validation_policy: policy,
        tick: Stats::from_samples(&mut tick_samples),
        systems: Stats::from_samples(&mut system_samples),
        validation: Stats::from_samples(&mut validation_samples),
        component_validation_median_ms: Stats::from_samples(&mut component_val_samples).median_ms,
        world_validation_only_median_ms: Stats::from_samples(&mut world_val_only_samples).median_ms,
        restore_validation_median_ms: Stats::from_samples(&mut restore_val_samples).median_ms,
        presentation: Stats::from_samples(&mut presentation_samples),
        other: Stats::from_samples(&mut other_samples),
        full_steps: validation_receipt.full_steps,
        partial_steps: validation_receipt.partial_steps,
        presentation_rows: presentation_receipt.rows,
        dirty_rows_last_step: presentation_receipt.dirty_rows_last_step,
        transform_patched_last_step: presentation_receipt.transform_patched_last_step,
        full_rebuilt_last_step: presentation_receipt.full_rebuilt_last_step,
        modifiers_run_last_step: presentation_receipt.modifiers_run_last_step,
        presentation_full_passes: presentation_receipt.full_passes,
        final_state_hash,
        matches_full_state: true,
    })
}

fn run_batch_case(
    count: usize,
    warmup_ticks: u32,
    measured_ticks: u32,
) -> Result<BatchCaseReport, String> {
    let policy = ValidationPolicy::Periodic {
        every: PERIODIC_EVERY,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.enable_sprite_batches()?;
    builder.register_resource(
        HORDE_CLOCK_RESOURCE,
        HordeClock {
            entity_count: count as u32,
            steps: 0,
        },
        |clock| {
            if (clock.entity_count as usize) <= MAX_2D_QUADS && clock.steps <= engine_core::MAX_TICK
            {
                Ok(())
            } else {
                Err("Invalid bench.horde_clock@1 state".into())
            }
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("bench.horde_move_batches")
            .writes(HORDE_CLOCK_RESOURCE)
            .writes(engine_core::SPRITE_BATCHES2D),
        horde_move_batches,
    )?;

    let mut engine = builder.build(build_empty_scene(count), 7)?;
    engine.set_presentation_mode(PresentationMode::DirtyRows);
    engine.set_validation_policy(policy)?;

    for _ in 0..warmup_ticks {
        engine.step(InputState::default())?;
    }
    let mut prev_batches = engine
        .sprite_batches()
        .cloned()
        .ok_or("SpriteBatches2d missing after warmup")?;

    let origin = Instant::now();
    let mut now_ms = || origin.elapsed().as_secs_f64() * 1000.0;

    let capacity = measured_ticks as usize;
    let mut tick_samples = Vec::with_capacity(capacity);
    let mut system_samples = Vec::with_capacity(capacity);
    let mut validation_samples = Vec::with_capacity(capacity);
    let mut presentation_samples = Vec::with_capacity(capacity);
    let mut other_samples = Vec::with_capacity(capacity);
    let mut interp_samples = Vec::with_capacity(capacity);
    let mut blended = SpriteBatches2d::default();

    for _ in 0..measured_ticks {
        let (result, profile) = engine.step_profiled(InputState::default(), &mut now_ms);
        result?;
        if !profile.clock_valid {
            return Err(format!(
                "Non-monotonic profiler clock on batch N={count} (periodic_300)"
            ));
        }
        let curr_batches = engine
            .sprite_batches()
            .ok_or("SpriteBatches2d missing after step")?;
        let interp_start = Instant::now();
        interpolate_sprite_batches_validated_into(&prev_batches, curr_batches, 0.5, &mut blended)?;
        let interp_ms = interp_start.elapsed().as_secs_f64() * 1000.0;
        black_box(&blended);
        prev_batches = curr_batches.clone();

        let systems_ms: f64 = profile
            .systems
            .iter()
            .map(|sample| sample.duration_ms)
            .sum();
        let validation_ms = phase_duration(&profile.phases, "component_validation")
            + phase_duration(&profile.phases, "world_validation")
            + phase_duration(&profile.phases, "restore_validation");
        let presentation_ms = phase_duration(&profile.phases, "presentation");
        let other_ms = (profile.total_ms - systems_ms - validation_ms - presentation_ms).max(0.0);

        tick_samples.push(profile.total_ms);
        system_samples.push(systems_ms);
        validation_samples.push(validation_ms);
        presentation_samples.push(presentation_ms);
        other_samples.push(other_ms);
        interp_samples.push(interp_ms);
    }

    let validation_receipt = engine.validation_receipt();
    let final_state_hash = engine.state_hash()?;

    Ok(BatchCaseReport {
        sprites: count,
        policy_label: "periodic_300",
        validation_policy: policy,
        tick: Stats::from_samples(&mut tick_samples),
        systems: Stats::from_samples(&mut system_samples),
        validation: Stats::from_samples(&mut validation_samples),
        presentation: Stats::from_samples(&mut presentation_samples),
        other: Stats::from_samples(&mut other_samples),
        interpolate_half: Stats::from_samples(&mut interp_samples),
        full_steps: validation_receipt.full_steps,
        partial_steps: validation_receipt.partial_steps,
        final_state_hash,
    })
}

fn parse_counts(raw: &str, max: usize, flag: &str) -> Result<Vec<usize>, String> {
    let counts = raw
        .split(',')
        .map(|part| {
            let count = part
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("Invalid count in {flag}: {part}"))?;
            if count == 0 || count > max {
                return Err(format!("Count {count} for {flag} must be in 1..={max}"));
            }
            Ok(count)
        })
        .collect::<Result<Vec<_>, String>>()?;
    if counts.is_empty() {
        return Err(format!("{flag} must contain at least one count"));
    }
    Ok(counts)
}

fn parse_args() -> Result<BenchConfig, String> {
    let mut mode = BenchMode::Entities;
    let mut entity_access = EntityAccessMode::Accessor;
    let mut entity_counts = DEFAULT_ENTITY_COUNTS.to_vec();
    let mut batch_counts = DEFAULT_BATCH_COUNTS.to_vec();
    let mut warmup_ticks = DEFAULT_WARMUP_TICKS;
    let mut measured_ticks = DEFAULT_MEASURED_TICKS;
    let mut spatial = false;
    let mut table = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => {
                let raw = args
                    .next()
                    .ok_or("--mode requires entities, batches, or both")?;
                mode = match raw.as_str() {
                    "entities" => BenchMode::Entities,
                    "batches" => BenchMode::Batches,
                    "both" => BenchMode::Both,
                    _ => return Err(format!("Invalid --mode value: {raw}")),
                };
            }
            "--entity-access" => {
                let raw = args
                    .next()
                    .ok_or("--entity-access requires accessor, uuid, or both")?;
                entity_access = match raw.as_str() {
                    "accessor" => EntityAccessMode::Accessor,
                    "uuid" => EntityAccessMode::Uuid,
                    "both" => EntityAccessMode::Both,
                    _ => return Err(format!("Invalid --entity-access value: {raw}")),
                };
            }
            "--warmup" => {
                let raw = args.next().ok_or("--warmup requires an integer value")?;
                warmup_ticks = raw
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid --warmup value: {raw}"))?;
            }
            "--ticks" => {
                let raw = args.next().ok_or("--ticks requires an integer value")?;
                measured_ticks = raw
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid --ticks value: {raw}"))?;
                if measured_ticks == 0 {
                    return Err("--ticks must be at least 1".into());
                }
            }
            "--counts" => {
                let raw = args
                    .next()
                    .ok_or("--counts requires a comma-separated list")?;
                entity_counts = parse_counts(&raw, MAX_ENTITIES, "--counts")?;
            }
            "--batch-counts" => {
                let raw = args
                    .next()
                    .ok_or("--batch-counts requires a comma-separated list")?;
                batch_counts = parse_counts(&raw, MAX_2D_QUADS, "--batch-counts")?;
            }
            "--spatial" => spatial = true,
            "--table" => table = true,
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    Ok(BenchConfig {
        mode,
        entity_access,
        entity_counts,
        batch_counts,
        warmup_ticks,
        measured_ticks,
        spatial,
        table,
    })
}

struct SpatialBenchReport {
    entries: usize,
    queries_per_tick: usize,
    rebuild: Stats,
    query_radius: Stats,
    query_segment: Stats,
    raycast_nearest: Stats,
    checksum: u64,
}

impl SpatialBenchReport {
    fn to_json(&self) -> Value {
        json!({
            "entries": self.entries,
            "queries_per_tick": self.queries_per_tick,
            "rebuild_ms": self.rebuild.to_json(),
            "query_radius_ms": self.query_radius.to_json(),
            "query_segment_ms": self.query_segment.to_json(),
            "raycast_nearest_ms": self.raycast_nearest.to_json(),
            "checksum": self.checksum,
        })
    }
}

fn run_spatial_bench(warmup_ticks: u32, measured_ticks: u32) -> Result<SpatialBenchReport, String> {
    const ENTRIES: usize = 16_000;
    const QUERIES: usize = 64;
    let mut positions: Vec<(f32, f32)> = (0..ENTRIES)
        .map(|i| {
            let col = (i % 128) as f32;
            let row = (i / 128) as f32;
            (
                ((col - 63.5) * 0.75).clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT),
                ((row - 63.5) * 0.75).clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT),
            )
        })
        .collect();
    let mut grid = SpatialHash2d::with_capacity(4.0, ENTRIES)?;
    let dt = 1.0_f32 / 60.0;

    let mut radius_queries = Vec::with_capacity(QUERIES);
    let mut segment_queries = Vec::with_capacity(QUERIES);
    let mut ray_queries = Vec::with_capacity(QUERIES);
    let mut batch_out: Vec<Vec<u32>> = (0..QUERIES).map(|_| Vec::with_capacity(128)).collect();
    let mut ray_out: Vec<Option<(u32, f32)>> = vec![None; QUERIES];

    let mut rebuild_samples = Vec::with_capacity(measured_ticks as usize);
    let mut radius_samples = Vec::with_capacity(measured_ticks as usize);
    let mut segment_samples = Vec::with_capacity(measured_ticks as usize);
    let mut ray_samples = Vec::with_capacity(measured_ticks as usize);
    let mut checksum = 0_u64;

    for step in 0..(warmup_ticks + measured_ticks) {
        let measured = step >= warmup_ticks;
        let t0 = Instant::now();
        grid.clear();
        for (i, pos) in positions.iter_mut().enumerate() {
            let (nx, ny) = step_position(i, u64::from(step), dt, pos.0, pos.1);
            *pos = (nx, ny);
            grid.insert(i as u32, nx, ny, 0.45)?;
        }
        let rebuild_ms = t0.elapsed().as_secs_f64() * 1000.0;

        radius_queries.clear();
        segment_queries.clear();
        ray_queries.clear();
        for q in 0..QUERIES {
            let (qx, qy) = positions[(q * 241) % ENTRIES];
            let (x1, y1) = positions[(q * 241 + 17) % ENTRIES];
            let angle = (q as f32) * 0.25;
            radius_queries.push((qx, qy, 4.0));
            segment_queries.push((qx, qy, x1, y1, 0.5));
            ray_queries.push((qx, qy, libm::cosf(angle), libm::sinf(angle), 20.0, 0.4));
        }

        let t1 = Instant::now();
        grid.query_radius_batch(&radius_queries, &mut batch_out);
        for hits in &batch_out {
            checksum = checksum.wrapping_add(hits.len() as u64);
        }
        let radius_ms = t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        grid.query_segment_batch(&segment_queries, &mut batch_out);
        for hits in &batch_out {
            checksum = checksum.wrapping_add(hits.len() as u64);
        }
        let segment_ms = t2.elapsed().as_secs_f64() * 1000.0;

        let t3 = Instant::now();
        grid.raycast_nearest_batch(&ray_queries, &mut ray_out);
        for hit in &ray_out {
            if let Some((id, _)) = *hit {
                checksum = checksum.wrapping_add(u64::from(id));
            }
        }
        let ray_ms = t3.elapsed().as_secs_f64() * 1000.0;

        if measured {
            rebuild_samples.push(rebuild_ms);
            radius_samples.push(radius_ms);
            segment_samples.push(segment_ms);
            ray_samples.push(ray_ms);
        }
    }
    black_box(checksum);

    Ok(SpatialBenchReport {
        entries: ENTRIES,
        queries_per_tick: QUERIES,
        rebuild: Stats::from_samples(&mut rebuild_samples),
        query_radius: Stats::from_samples(&mut radius_samples),
        query_segment: Stats::from_samples(&mut segment_samples),
        raycast_nearest: Stats::from_samples(&mut ray_samples),
        checksum,
    })
}

fn print_table(
    cases: &[CaseReport],
    uuid_cases: &[CaseReport],
    batch_cases: &[BatchCaseReport],
    spatial: Option<&SpatialBenchReport>,
    config: &BenchConfig,
) {
    if !cases.is_empty() {
        println!(
            "| Entities | Access | Validation | Tick median / p95 / max (ms) | Systems median (ms) | World validation median / max (ms) | Presentation median (ms) | Other median (ms) | Patched / Rebuilt / Modifiers |"
        );
        println!("| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
        for case in cases.iter().chain(uuid_cases.iter()) {
            println!(
                "| {} | {} | {} | {:.3} / {:.3} / {:.3} | {:.3} | {:.3} / {:.3} | {:.3} | {:.3} | {} / {} / {} |",
                case.entities,
                case.access_label,
                case.policy_label,
                case.tick.median_ms,
                case.tick.p95_ms,
                case.tick.max_ms,
                case.systems.median_ms,
                case.validation.median_ms,
                case.validation.max_ms,
                case.presentation.median_ms,
                case.other.median_ms,
                case.transform_patched_last_step,
                case.full_rebuilt_last_step,
                case.modifiers_run_last_step,
            );
        }
    }
    if !batch_cases.is_empty() {
        if !cases.is_empty() {
            println!();
        }
        println!(
            "| Batch Sprites | Validation | Tick median / p95 / max (ms) | Systems median (ms) | Validation median / max (ms) | Presentation median (ms) | Interp(0.5) median / p95 (ms) |"
        );
        println!("| ---: | --- | ---: | ---: | ---: | ---: | ---: |");
        for case in batch_cases {
            println!(
                "| {} | {} | {:.3} / {:.3} / {:.3} | {:.3} | {:.3} / {:.3} | {:.3} | {:.3} / {:.3} |",
                case.sprites,
                case.policy_label,
                case.tick.median_ms,
                case.tick.p95_ms,
                case.tick.max_ms,
                case.systems.median_ms,
                case.validation.median_ms,
                case.validation.max_ms,
                case.presentation.median_ms,
                case.interpolate_half.median_ms,
                case.interpolate_half.p95_ms,
            );
        }
    }
    if let Some(sp) = spatial {
        if !cases.is_empty() || !batch_cases.is_empty() {
            println!();
        }
        println!(
            "| SpatialHash2d Entries | Queries/tick | Rebuild med / p95 (ms) | Radius(64) med / p95 (ms) | Segment(64) med / p95 (ms) | Raycast(64) med / p95 (ms) |"
        );
        println!("| ---: | ---: | ---: | ---: | ---: | ---: |");
        println!(
            "| {} | {} | {:.3} / {:.3} | {:.3} / {:.3} | {:.3} / {:.3} | {:.3} / {:.3} |",
            sp.entries,
            sp.queries_per_tick,
            sp.rebuild.median_ms,
            sp.rebuild.p95_ms,
            sp.query_radius.median_ms,
            sp.query_radius.p95_ms,
            sp.query_segment.median_ms,
            sp.query_segment.p95_ms,
            sp.raycast_nearest.median_ms,
            sp.raycast_nearest.p95_ms,
        );
    }
    eprintln!(
        "profile={} warmup_ticks={} measured_ticks={} all_hashes_matched={}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        config.warmup_ticks,
        config.measured_ticks,
        cases.iter().all(|c| c.matches_full_state),
    );
}

fn main() -> Result<(), String> {
    let config = parse_args()?;
    let mut cases = Vec::new();
    let mut uuid_cases = Vec::new();
    let mut batch_cases = Vec::new();

    if matches!(config.mode, BenchMode::Entities | BenchMode::Both) {
        let primary_accessor = !matches!(config.entity_access, EntityAccessMode::Uuid);
        for &count in &config.entity_counts {
            let full = run_entity_case(
                count,
                ValidationPolicy::Full,
                "full",
                primary_accessor,
                config.warmup_ticks,
                config.measured_ticks,
            )?;
            let mut periodic = run_entity_case(
                count,
                ValidationPolicy::Periodic {
                    every: PERIODIC_EVERY,
                },
                "periodic_300",
                primary_accessor,
                config.warmup_ticks,
                config.measured_ticks,
            )?;
            periodic.matches_full_state = periodic.final_state_hash == full.final_state_hash;
            if !periodic.matches_full_state {
                return Err(format!(
                    "State hash mismatch between Full and Periodic({PERIODIC_EVERY}) for N={count}"
                ));
            }
            if matches!(config.entity_access, EntityAccessMode::Both) {
                let mut uuid_periodic = run_entity_case(
                    count,
                    ValidationPolicy::Periodic {
                        every: PERIODIC_EVERY,
                    },
                    "periodic_300",
                    false,
                    config.warmup_ticks,
                    config.measured_ticks,
                )?;
                uuid_periodic.matches_full_state =
                    uuid_periodic.final_state_hash == full.final_state_hash;
                if !uuid_periodic.matches_full_state {
                    return Err(format!(
                        "State hash mismatch between ComponentWriteAccessor and UUID get_mut for N={count}"
                    ));
                }
                uuid_cases.push(uuid_periodic);
            }
            cases.push(full);
            cases.push(periodic);
        }
    }

    if matches!(config.mode, BenchMode::Batches | BenchMode::Both) {
        for &count in &config.batch_counts {
            batch_cases.push(run_batch_case(
                count,
                config.warmup_ticks,
                config.measured_ticks,
            )?);
        }
    }

    let spatial = if config.spatial {
        Some(run_spatial_bench(
            config.warmup_ticks,
            config.measured_ticks,
        )?)
    } else {
        None
    };

    if config.table {
        print_table(&cases, &uuid_cases, &batch_cases, spatial.as_ref(), &config);
    } else {
        let mut report = json!({
            "scope": "native_horde_moving_sprites",
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "presentation_mode": PresentationMode::DirtyRows,
            "warmup_ticks": config.warmup_ticks,
            "measured_ticks": config.measured_ticks,
            "periodic_every": PERIODIC_EVERY,
            "passed": cases.iter().chain(uuid_cases.iter()).all(|c| c.matches_full_state),
            "cases": cases.iter().map(CaseReport::to_json).collect::<Vec<_>>(),
        });
        if !uuid_cases.is_empty() {
            report["uuid_cases"] = json!(
                uuid_cases
                    .iter()
                    .map(CaseReport::to_json)
                    .collect::<Vec<_>>()
            );
        }
        if !batch_cases.is_empty() {
            report["batch_cases"] = json!(
                batch_cases
                    .iter()
                    .map(BatchCaseReport::to_json)
                    .collect::<Vec<_>>()
            );
        }
        if let Some(sp) = spatial {
            report["spatial"] = sp.to_json();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize horde_bench report")
        );
    }
    Ok(())
}
