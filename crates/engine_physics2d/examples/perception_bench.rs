//! Bounded complete-tick sight benchmark. No renderer, game or private project.
#[allow(dead_code)]
#[path = "../../engine_features/examples/support/perception.rs"]
mod fixture;

use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform, canonical_hash};
use engine_features::{
    FeaturesPlugin, PERCEPTION, PERCEPTION_TARGET, Perception, PerceptionBudgetedPlugin,
    PerceptionDimension, PerceptionPlugin, PerceptionTarget, inspect_perception,
    inspect_perception_budget, perception_sight_observation,
};
use engine_model::{EntityDef, Scene};
use engine_physics2d::{Physics2dPlugin, RayQuery2d, ray_cast};
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, time::Instant};

fn sensor(index: usize) -> String {
    if index == 0 {
        fixture::SENSOR.into()
    } else {
        format!("79110000-0000-4000-8000-{:012x}", index)
    }
}
fn target(index: usize) -> String {
    if index == 0 {
        fixture::TARGET.into()
    } else {
        format!("79120000-0000-4000-8000-{:012x}", index)
    }
}
fn blocker(index: usize) -> String {
    if index == 0 {
        fixture::WALL.into()
    } else {
        format!("79130000-0000-4000-8000-{:012x}", index)
    }
}
fn phase(tick: u64) -> u64 {
    tick % 32
}
fn target_front(tick: u64) -> bool {
    !(16..24).contains(&phase(tick))
}
fn wall_closed(tick: u64) -> bool {
    phase(tick) < 8
}

fn scene(kind: &str, sensors: usize, targets: usize, obstacles: usize) -> Scene {
    let mut scene = fixture::physical_scene(true);
    scene.entities.clear();
    for index in 0..sensors {
        let y = if kind == "dense" {
            index as f32 * 0.025
        } else {
            index as f32 * 64.
        };
        scene.entities.insert(
            sensor(index),
            EntityDef {
                label: format!("Perception benchmark sensor {index}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0., y, 0.],
                            ..Default::default()
                        }),
                    ),
                    (
                        PERCEPTION.into(),
                        json!(Perception {
                            dimension: PerceptionDimension::Xy,
                            range: 20.,
                            cone_cos: 0.5,
                            forward: [1., 0., 0.],
                            memory_ticks: 8,
                            occlusion: true,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    for index in 0..targets {
        let (x, y) = if kind == "dense" {
            (8. + (index / 16) as f32 * 0.1, (index % 16) as f32 * 0.1)
        } else {
            (8., (index / 4) as f32 * 64. + (index % 4) as f32 * 0.25)
        };
        scene.entities.insert(
            target(index),
            EntityDef {
                label: format!("Perception benchmark target {index}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [x, y, 0.],
                            ..Default::default()
                        }),
                    ),
                    (PERCEPTION_TARGET.into(), json!(PerceptionTarget::default())),
                ]),
            },
        );
    }
    let template = fixture::physical_scene(true).entities[fixture::WALL].clone();
    for index in 0..obstacles {
        let mut entity = template.clone();
        entity.label = format!("Perception benchmark physical blocker {index}");
        entity.components.insert(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [4., index as f32 * 64., 0.],
                scale: [0.5, 8., 1.],
                ..Default::default()
            }),
        );
        scene.entities.insert(blocker(index), entity);
    }
    scene.label = format!(
        "Perception benchmark {kind}, {sensors} sensors, {targets} targets, {obstacles} blockers"
    );
    scene
}

fn builder(mode: &str, sight_budget: usize) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(PerceptionPlugin)?;
    if mode == "budgeted" {
        builder.add_plugin(PerceptionBudgetedPlugin { sight_budget })?;
    }
    builder.add_system(
        SystemDescriptor::new("perception.benchmark.motion")
            .before("physics2d.step")
            .before("features.perception"),
        |world, context| {
            world
                .get_mut::<Transform>(fixture::WALL)
                .ok_or("Missing benchmark blocker")?
                .translation[1] = if wall_closed(context.tick) {
                0.
            } else {
                -10000.
            };
            world
                .get_mut::<Transform>(fixture::TARGET)
                .ok_or("Missing benchmark target")?
                .translation[0] = if target_front(context.tick) { 8. } else { -8. };
            Ok(())
        },
    )?;
    Ok(builder)
}

fn in_cone(source: &Perception, origin: [f32; 3], position: [f32; 3]) -> bool {
    let x = position[0] - origin[0];
    let y = position[1] - origin[1];
    let distance = (x * x + y * y).sqrt();
    distance <= source.range && (distance < 1e-6 || x >= distance * source.cone_cos)
}
fn complete_hash(run: &Engine) -> Result<String, String> {
    canonical_hash(&(run.snapshot()?, run.checkpoint()?))
}

/// Expected rectangle/cone geometry is independent of producer memory replay.
/// Every full sampled frame and primary physical ray is checked outside timing.
fn observe(
    run: &Engine,
    kind: &str,
    sensors: usize,
    targets: usize,
    mode: &str,
) -> Result<Value, String> {
    let mut candidate_samples = 0usize;
    let mut expected_rays = 0usize;
    let mut blocked_samples = 0usize;
    let mut memories = 0usize;
    let mut fresh_sensor_visibility = Vec::new();
    for index in 0..sensors {
        let owner = sensor(index);
        let source = run.world().get::<Perception>(&owner).unwrap();
        let state = inspect_perception(run.world(), &owner)?;
        let frame = state.frame.as_ref().ok_or("Missing sampled sight frame")?;
        // Systems sample context.tick before Engine::step increments the public
        // boundary clock. The first completed frame therefore has epoch zero.
        if state.sampled_tick.checked_add(1) != Some(run.world().tick())
            || if mode == "default" {
                frame.sight.len() != targets
            } else {
                !frame.sight.is_empty() && frame.sight.len() != targets
            }
        {
            return Err(format!(
                "Default perception frame mismatch: sample_epoch={}, completed_boundary={}, targets={}/{}",
                state.sampled_tick,
                run.world().tick(),
                frame.sight.len(),
                targets
            ));
        }
        candidate_samples += frame.sight.len();
        memories += state.memories.len();
        if let Some(sample) = frame
            .sight
            .iter()
            .find(|sample| sample.target == fixture::TARGET)
        {
            fresh_sensor_visibility.push(json!({
                "sensor": index,
                "visible": in_cone(source,frame.origin,sample.position)&&!sample.blocked
            }));
        }
        for sample in &frame.sight {
            let current = run
                .world()
                .get::<Transform>(&sample.target)
                .ok_or("Unknown sampled target")?
                .translation;
            if sample.position != current {
                return Err("Sight frame contains a stale target pose".into());
            }
            let admitted = in_cone(source, frame.origin, sample.position);
            let expected_blocked =
                admitted && (kind == "sparse" && index != 0 || wall_closed(state.sampled_tick));
            if sample.blocked != expected_blocked {
                return Err(format!(
                    "Physical perception blocker oracle differs at tick{} sensor{index}",
                    run.world().tick()
                ));
            }
            expected_rays += usize::from(admitted);
            blocked_samples += usize::from(sample.blocked);
        }
    }
    let primary = inspect_perception(run.world(), fixture::SENSOR)?;
    let sample = primary
        .frame
        .as_ref()
        .unwrap()
        .sight
        .iter()
        .find(|sample| sample.target == fixture::TARGET);
    let current_target = run
        .world()
        .get::<Transform>(fixture::TARGET)
        .unwrap()
        .translation;
    let dx = current_target[0];
    let dy = current_target[1];
    let distance = (dx * dx + dy * dy).sqrt();
    let physical = ray_cast(
        run.world(),
        &RayQuery2d {
            origin: [dx / distance * 0.0001, dy / distance * 0.0001],
            direction: [dx / distance, dy / distance],
            max_distance: distance - 0.0002,
            excluded_entities: vec![fixture::SENSOR.into(), fixture::TARGET.into()],
            ..Default::default()
        },
    )?
    .is_some();
    if sample.is_some_and(|sample| target_front(primary.sampled_tick) && physical != sample.blocked)
    {
        return Err("Primary sight differs from completed Rapier query".into());
    }
    let expected_visible = target_front(primary.sampled_tick) && !wall_closed(primary.sampled_tick);
    let visible = primary
        .memories
        .iter()
        .any(|memory| memory.target == fixture::TARGET && memory.visible);
    if visible != (expected_visible && sample.is_some()) {
        return Err(
            "Primary sensor failed to detect moving blocker/target on its completed tick".into(),
        );
    }
    let budget = inspect_perception_budget(run.world());
    if budget.as_ref().is_some_and(|budget| {
        budget.last_sensors_sampled != fresh_sensor_visibility.len()
            || budget.last_reserved_units != fresh_sensor_visibility.len() * targets
            || budget.last_reserved_units > budget.sight_budget
    }) {
        return Err(
            "Sight budget observation disagrees with complete sampled sensor frames".into(),
        );
    }
    let dated_primary = if mode == "budgeted" {
        perception_sight_observation(run.world(), fixture::SENSOR, 216000)?
    } else {
        None
    };
    Ok(json!({
        "tick": run.world().tick(),
        "candidate_samples": candidate_samples,
        "derived_rays": expected_rays,
        "blocked_samples": blocked_samples,
        "retained_memories": memories,
        "primary_visible": visible,
        "primary_sight_tick": primary.sampled_tick,
        "fresh_sensor_visibility": fresh_sensor_visibility,
        "budget": budget,
        "dated_primary_sight": dated_primary
    }))
}

fn summary(samples: &[f64]) -> Value {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    json!({
        "samples": samples.len(),
        "minimum_ms": sorted[0],
        "median_ms": sorted[(sorted.len()-1)/2],
        "p95_ms": sorted[(sorted.len()*95).div_ceil(100).saturating_sub(1)],
        "peak_ms": sorted[sorted.len()-1],
        "total_ms": samples.iter().sum::<f64>()
    })
}
#[derive(Clone, Copy)]
struct Config {
    sensors: usize,
    targets: usize,
    obstacles: usize,
    warmup: usize,
    ticks: usize,
    profile: bool,
    sight_budget: usize,
}
fn event(changed: u64, sensor: usize, status: &str, detected: Option<u64>) -> Value {
    json!({
        "kind": match phase(changed){0=>"blocker_entered",8=>"blocker_left",16=>"target_left_cone",_=>"target_entered_cone"},
        "sensor": sensor,
        "changed_tick": changed,
        "status": status,
        "detected_tick": detected,
        "completed_sample_latency_ticks": detected.map(|tick|tick-changed),
        "behavior_read_latency_ticks": detected.map(|tick|tick-changed+1)
    })
}
fn detect(
    pending: &mut BTreeMap<(u64, usize), bool>,
    observed: &Value,
    kind: &str,
    sensors: usize,
    warmup: usize,
    events: &mut Vec<Value>,
) -> Result<(), String> {
    let epoch = observed["tick"]
        .as_u64()
        .ok_or("Missing completed boundary")?
        .checked_sub(1)
        .ok_or("Invalid completed boundary")?;
    let expired: Vec<_> = pending
        .keys()
        .copied()
        .filter(|(changed, _)| epoch >= changed + 8)
        .collect();
    for (changed, sensor) in expired {
        pending.remove(&(changed, sensor));
        events.push(event(changed, sensor, "missed_transient", None));
    }
    if epoch >= warmup as u64 && [0, 8, 16, 24].contains(&phase(epoch)) {
        let affected = if kind == "dense" { sensors } else { 1 };
        for sensor in 0..affected {
            pending.insert((epoch, sensor), [8, 24].contains(&phase(epoch)));
        }
    }
    let fresh = observed["fresh_sensor_visibility"]
        .as_array()
        .ok_or("Missing fresh sight observations")?;
    let mut detected = Vec::new();
    for (key, expected) in pending.iter() {
        if fresh.iter().any(|sample| {
            sample["sensor"].as_u64() == Some(key.1 as u64)
                && sample["visible"].as_bool() == Some(*expected)
        }) {
            detected.push(*key);
        }
    }
    for (changed, sensor) in detected {
        pending.remove(&(changed, sensor));
        events.push(event(changed, sensor, "detected", Some(epoch)));
    }
    Ok(())
}
fn trial(kind: &str, mode: &str, config: Config) -> Result<Value, String> {
    let Config {
        sensors,
        targets,
        obstacles,
        warmup,
        ticks,
        profile,
        sight_budget,
    } = config;
    let source = scene(kind, sensors, targets, obstacles);
    let admission = Instant::now();
    let mut run = builder(mode, sight_budget)?.build(source.clone(), 23)?;
    let admission_ms = admission.elapsed().as_secs_f64() * 1000.;
    let mut hashes = Vec::new();
    let mut timings = Vec::new();
    let mut observations = Vec::new();
    let mut events = Vec::new();
    let mut pending_events = BTreeMap::new();
    for index in 0..warmup + ticks {
        let started = Instant::now();
        run.step(InputState::default())?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        let observed = observe(&run, kind, sensors, targets, mode)?;
        hashes.push(complete_hash(&run)?);
        detect(
            &mut pending_events,
            &observed,
            kind,
            sensors,
            warmup,
            &mut events,
        )?;
        if index >= warmup {
            timings.push(elapsed);
            observations.push(observed);
        }
        black_box(run.world());
    }
    let checkpoint = run.checkpoint()?;
    let checkpoint_bytes = serde_json::to_vec(&checkpoint)
        .map_err(|error| error.to_string())?
        .len();
    let restored = builder(mode, sight_budget)?.restore_checkpoint(source.clone(), checkpoint)?;
    if complete_hash(&run)? != complete_hash(&restored)? {
        return Err("Perception benchmark complete final save changed on restore".into());
    }
    let mut profiles = BTreeMap::<String, Vec<f64>>::new();
    eprintln!(
        "perception_bench mode={mode} kind={kind}: measured {ticks} ticks, peak {:.3}ms; profile={profile}",
        timings.iter().copied().fold(0., f64::max)
    );
    if profile {
        let mut profiled = builder(mode, sight_budget)?.build(source, 23)?;
        let clock = Instant::now();
        for (index, expected_hash) in hashes.iter().enumerate() {
            let (result, report) = profiled.step_profiled(InputState::default(), &mut || {
                clock.elapsed().as_secs_f64() * 1000.
            });
            result?;
            if !report.clock_valid {
                return Err("Perception benchmark profile clock invalid".into());
            }
            if complete_hash(&profiled)? != *expected_hash {
                return Err("Profiled stepping changed complete authoritative state".into());
            }
            if index >= warmup {
                profiles
                    .entry("complete_profiled_tick".into())
                    .or_default()
                    .push(report.total_ms);
                for sample in report.phases {
                    profiles
                        .entry(format!("phase:{}", sample.name))
                        .or_default()
                        .push(sample.duration_ms);
                }
                for sample in report.systems {
                    profiles
                        .entry(format!("system:{}", sample.name))
                        .or_default()
                        .push(sample.duration_ms);
                }
            }
        }
    }
    let profile_summary: BTreeMap<_, _> = profiles
        .iter()
        .map(|(name, samples)| (name, summary(samples)))
        .collect();
    let complete_state_sequence_sha256 = canonical_hash(&hashes)?;
    let sensors_per_tick = if mode == "default" {
        sensors
    } else {
        (sight_budget / targets).max(1).min(sensors)
    };
    let stable_sweep_ticks = sensors.div_ceil(sensors_per_tick);
    let latency_bound_ticks = stable_sweep_ticks as u64 - 1;
    let assert_latency = stable_sweep_ticks <= 8;
    let final_epoch = run
        .world()
        .tick()
        .checked_sub(1)
        .ok_or("Missing completed benchmark epoch")?;
    let overdue_at_horizon = pending_events
        .keys()
        .filter(|(changed, _)| final_epoch - changed >= latency_bound_ticks)
        .count();
    for ((changed, sensor), _) in pending_events {
        events.push(event(changed, sensor, "pending_at_horizon", None));
    }
    let mut latencies: Vec<_> = events
        .iter()
        .filter_map(|event| event["completed_sample_latency_ticks"].as_u64())
        .collect();
    latencies.sort_unstable();
    let missed_transients = events
        .iter()
        .filter(|event| event["status"] == "missed_transient")
        .count();
    if assert_latency
        && (missed_transients != 0
            || overdue_at_horizon != 0
            || latencies
                .iter()
                .any(|latency| *latency > latency_bound_ticks))
    {
        return Err(format!(
            "Perception {mode}/{kind} violated stable {stable_sweep_ticks}-tick sweep: latency bound={latency_bound_ticks}, misses={missed_transients}, overdue horizon={overdue_at_horizon}, maximum latency={:?}",
            latencies.last()
        ));
    }
    let detection_summary = json!({
        "detected": latencies.len(),
        "missed_transients": missed_transients,
        "pending_at_horizon": events.iter().filter(|event|event["status"]=="pending_at_horizon").count(),
        "overdue_at_horizon": overdue_at_horizon,
        "expected_stable_sweep_ticks": stable_sweep_ticks,
        "expected_latency_bound_ticks": latency_bound_ticks,
        "latency_bound_asserted": assert_latency,
        "maximum_completed_sample_latency_ticks": latencies.last(),
        "p95_completed_sample_latency_ticks": if latencies.is_empty(){None}else{Some(latencies[(latencies.len()*95).div_ceil(100).saturating_sub(1)])},
        "scope": "Every dense sensor reacts to the moving primary target/blocker; sparse geometry affects sensor0 only. Events expire when geometry changes again after8ticks. When the stable full-sensor sweep fits this dwell, a passing run requires zero missed transients and every detection within sweep-1 ticks; horizon-pending events may not already exceed that bound. Slower sweeps report misses explicitly without asserting detection of each transient."
    });
    Ok(json!({
        "mode": mode,
        "sight_budget": if mode=="budgeted"{Some(sight_budget)}else{None},
        "kind": kind,
        "sensors": sensors,
        "targets": targets,
        "obstacles": obstacles,
        "warmup_ticks": warmup,
        "measured_ticks": ticks,
        "admission_ms": admission_ms,
        "complete_tick": summary(&timings),
        "tick_ms": timings,
        "observations": observations,
        "detection_events": events,
        "detection_summary": detection_summary,
        "profile_pass": profile_summary,
        "checkpoint_bytes": checkpoint_bytes,
        "final_complete_state_sha256": hashes.last(),
        "complete_state_sequence_sha256": complete_state_sequence_sha256,
        "all_tick_complete_state_sha256": hashes,
        "complete_profiled_state_matches": profile,
        "complete_final_restore_matches": true
    }))
}
fn argument(name: &str) -> Result<Option<String>, String> {
    let args: Vec<_> = std::env::args().collect();
    match args.iter().position(|arg| arg == name) {
        Some(index) => args
            .get(index + 1)
            .cloned()
            .map(Some)
            .ok_or_else(|| format!("Missing {name}")),
        None => Ok(None),
    }
}
fn number(name: &str, default: usize) -> Result<usize, String> {
    argument(name)?
        .map(|value| value.parse().map_err(|_| format!("Invalid {name}")))
        .unwrap_or(Ok(default))
}
fn run() -> Result<Value, String> {
    let sensors = number("--sensors", 32)?;
    let targets = number("--targets", 128)?;
    let obstacles = number("--obstacles", 256)?;
    let warmup = number("--warmup", 16)?;
    let ticks = number("--ticks", 96)?;
    let trials = number("--trials", 3)?;
    let sight_budget = number("--sight-budget", 512)?;
    let mode = argument("--mode")?.unwrap_or("default".into());
    if !["default", "budgeted", "paired"].contains(&mode.as_str())
        || !(128..=4096).contains(&sight_budget)
    {
        return Err("Require --mode default|budgeted|paired --sight-budget128..4096".into());
    }
    if !(1..=32).contains(&sensors)
        || !(1..=128).contains(&targets)
        || !(32..=256).contains(&obstacles)
        || warmup > 1024
        || !(32..=1024).contains(&ticks)
        || !(1..=10).contains(&trials)
    {
        return Err("Require sensors1..32 targets1..128 obstacles32..256 warmup0..1024 ticks32..1024 trials1..10".into());
    }
    let kinds = match argument("--kind")? {
        Some(kind) if ["dense", "sparse"].contains(&kind.as_str()) => vec![kind],
        Some(_) => return Err("Require --kind dense|sparse".into()),
        None => vec!["dense".into(), "sparse".into()],
    };
    let profile = std::env::args().any(|arg| arg == "--profile");
    let mut observations = Vec::new();
    for kind in kinds {
        for sample in 0..trials {
            let modes = if mode == "paired" {
                if sample % 2 == 0 {
                    vec!["default", "budgeted"]
                } else {
                    vec!["budgeted", "default"]
                }
            } else {
                vec![mode.as_str()]
            };
            for mode in modes {
                eprintln!(
                    "perception_bench start mode={mode} kind={kind} trial={sample} warmup={warmup} ticks={ticks}"
                );
                let mut report = trial(
                    &kind,
                    mode,
                    Config {
                        sensors,
                        targets,
                        obstacles,
                        warmup,
                        ticks,
                        profile,
                        sight_budget,
                    },
                )?;
                report["trial"] = json!(sample);
                observations.push(report);
                eprintln!("perception_bench finished mode={mode} kind={kind} trial={sample}");
            }
        }
    }
    Ok(json!({
        "passed": true,
        "observations": observations,
        "scope": "Monotonic CPU time around complete Engine::step after bounded warmup. Default and opt-in budgeted modes use identical authored scene and motion schedule. Dense/sparse means all/nearby cone-range candidates; default still visits every target declaration per sensor. Derived ray counts reflect sampled cone/range admission, not instrumented solver callbacks. Independent rectangle/cone and completed Rapier primary-ray oracles, complete-state SHA256, restore checks and optional separate Engine::step_profiled pass run outside main timings. Profiled pass must match complete snapshot/checkpoint state at every tick. Moving blocker/target events test every affected sensor, distinguishing dated detection latency, missed transients and horizon-pending observations. Prior-frame consumers read a detected sample on the next simulation epoch. Sparse primarysensor0 may align with the sweep; dense all-sensor latency avoids that alignment. Default scene/catalog and hash(snapshot,checkpoint) sequence semantics match the original baseline. Other physical blockers expose collider traversal costs. Complete-world validation and preemption are included; no renderer/device or frame-rate guarantee."
    }))
}
fn main() {
    match run() {
        Ok(result) => println!("{}", json!({"ok":true,"result":result})),
        Err(error) => {
            eprintln!("{}", json!({"ok":false,"error":error}));
            std::process::exit(1);
        }
    }
}
