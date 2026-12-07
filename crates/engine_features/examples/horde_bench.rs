//! Native CPU horde-scale benchmark: N moving `engine.sprite@1` entities under
//! `ValidationPolicy::Full` and `ValidationPolicy::Periodic { every: 300 }`.
//!
//! Run in release mode:
//! `cargo run --release -p engine_features --example horde_bench --locked -j2`
//!
//! Measures simulation, validation, and presentation CPU work only; excludes
//! GPU submission, windowing, and browser frame pacing.

use engine_core::{
    EngineBuilder, EngineWorld, InputState, PresentationMode, SystemDescriptor, TickContext,
    Transform, ValidationPolicy,
};
use engine_features::FeaturesPlugin;
use engine_model::{EntityDef, MAX_ENTITIES, Scene, Sprite};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::OnceLock, time::Instant};

const DEFAULT_COUNTS: &[usize] = &[500, 2_000, 4_000];
const DEFAULT_WARMUP_TICKS: u32 = 60;
const DEFAULT_MEASURED_TICKS: u32 = 300;
const PERIODIC_EVERY: u32 = 300;
const HORDE_CLOCK_RESOURCE: &str = "bench.horde_clock@1";
const ARENA_HALF_EXTENT: f32 = 50.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct HordeClock {
    entity_count: u32,
    steps: u64,
}

struct BenchConfig {
    counts: Vec<usize>,
    warmup_ticks: u32,
    measured_ticks: u32,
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

fn horde_move(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let (count, step) = {
        let clock = world
            .resource_mut::<HordeClock>()
            .ok_or("Missing bench.horde_clock@1 resource")?;
        clock.steps = clock.steps.saturating_add(1);
        (clock.entity_count as usize, clock.steps)
    };
    let ids = entity_ids();
    let dt = context.dt;
    let flip = if (step / 120).is_multiple_of(2) {
        1.0_f32
    } else {
        -1.0_f32
    };
    for (index, id) in ids.iter().take(count).enumerate() {
        let vx = (1.5 + ((index % 17) as f32) * 0.25) * flip;
        let vy = (1.25 + ((index % 13) as f32) * 0.2) * if index % 2 == 0 { flip } else { -flip };
        let transform = world
            .get_mut::<Transform>(id)
            .ok_or_else(|| format!("Missing Transform on horde sprite {id}"))?;
        let mut x = transform.translation[0] + vx * dt;
        let mut y = transform.translation[1] + vy * dt;
        if x > ARENA_HALF_EXTENT {
            x -= 2.0 * ARENA_HALF_EXTENT;
        } else if x < -ARENA_HALF_EXTENT {
            x += 2.0 * ARENA_HALF_EXTENT;
        }
        if y > ARENA_HALF_EXTENT {
            y -= 2.0 * ARENA_HALF_EXTENT;
        } else if y < -ARENA_HALF_EXTENT {
            y += 2.0 * ARENA_HALF_EXTENT;
        }
        transform.translation[0] = x;
        transform.translation[1] = y;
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
    presentation_full_passes: u64,
    final_state_hash: String,
    matches_full_state: bool,
}

impl CaseReport {
    fn to_json(&self) -> Value {
        json!({
            "entities": self.entities,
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
                "full_passes": self.presentation_full_passes,
            },
            "final_state_hash": self.final_state_hash,
            "matches_full_state": self.matches_full_state,
        })
    }
}

fn run_case(
    count: usize,
    policy: ValidationPolicy,
    policy_label: &'static str,
    warmup_ticks: u32,
    measured_ticks: u32,
) -> Result<CaseReport, String> {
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
        horde_move,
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
    let final_state_hash = engine.snapshot()?.state_hash;

    Ok(CaseReport {
        entities: count,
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
        presentation_full_passes: presentation_receipt.full_passes,
        final_state_hash,
        matches_full_state: true,
    })
}

fn parse_args() -> Result<BenchConfig, String> {
    let mut counts = DEFAULT_COUNTS.to_vec();
    let mut warmup_ticks = DEFAULT_WARMUP_TICKS;
    let mut measured_ticks = DEFAULT_MEASURED_TICKS;
    let mut table = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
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
                counts = raw
                    .split(',')
                    .map(|part| {
                        let count = part
                            .trim()
                            .parse::<usize>()
                            .map_err(|_| format!("Invalid entity count in --counts: {part}"))?;
                        if count == 0 || count > MAX_ENTITIES {
                            return Err(format!(
                                "Entity count {count} must be in 1..={MAX_ENTITIES}"
                            ));
                        }
                        Ok(count)
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                if counts.is_empty() {
                    return Err("--counts must contain at least one count".into());
                }
            }
            "--table" => table = true,
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    Ok(BenchConfig {
        counts,
        warmup_ticks,
        measured_ticks,
        table,
    })
}

fn print_table(cases: &[CaseReport], config: &BenchConfig) {
    println!(
        "| Entities | Validation | Tick median / p95 / max (ms) | Systems median (ms) | World validation median / max (ms) | Presentation median (ms) | Other median (ms) |"
    );
    println!("| ---: | --- | ---: | ---: | ---: | ---: | ---: |");
    for case in cases {
        println!(
            "| {} | {} | {:.3} / {:.3} / {:.3} | {:.3} | {:.3} / {:.3} | {:.3} | {:.3} |",
            case.entities,
            case.policy_label,
            case.tick.median_ms,
            case.tick.p95_ms,
            case.tick.max_ms,
            case.systems.median_ms,
            case.validation.median_ms,
            case.validation.max_ms,
            case.presentation.median_ms,
            case.other.median_ms,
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
    let mut cases = Vec::with_capacity(config.counts.len() * 2);

    for &count in &config.counts {
        let full = run_case(
            count,
            ValidationPolicy::Full,
            "full",
            config.warmup_ticks,
            config.measured_ticks,
        )?;
        let mut periodic = run_case(
            count,
            ValidationPolicy::Periodic {
                every: PERIODIC_EVERY,
            },
            "periodic_300",
            config.warmup_ticks,
            config.measured_ticks,
        )?;
        periodic.matches_full_state = periodic.final_state_hash == full.final_state_hash;
        if !periodic.matches_full_state {
            return Err(format!(
                "State hash mismatch between Full and Periodic({PERIODIC_EVERY}) for N={count}"
            ));
        }
        cases.push(full);
        cases.push(periodic);
    }

    if config.table {
        print_table(&cases, &config);
    } else {
        let report = json!({
            "scope": "native_horde_moving_sprites",
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "presentation_mode": PresentationMode::DirtyRows,
            "warmup_ticks": config.warmup_ticks,
            "measured_ticks": config.measured_ticks,
            "periodic_every": PERIODIC_EVERY,
            "passed": cases.iter().all(|c| c.matches_full_state),
            "cases": cases.iter().map(CaseReport::to_json).collect::<Vec<_>>(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize horde_bench report")
        );
    }
    Ok(())
}
