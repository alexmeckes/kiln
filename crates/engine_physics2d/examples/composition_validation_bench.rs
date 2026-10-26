//! Native release attribution on one immutable state of the composition fixture.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/composition_scaling.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::{Component, EngineWorld, InputState, Sprite, Transform, canonical_hash};
use engine_features::*;
use engine_model::Scene;
use engine_physics2d::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, time::Instant};

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn options() -> Result<(usize, Option<usize>), String> {
    let mut samples = None;
    let mut actors = None;
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let slot = match name.as_str() {
            "--samples" => &mut samples,
            "--actors" => &mut actors,
            _ => return Err(format!("Unknown option {name}")),
        };
        if slot.is_some() {
            return Err(format!("Repeated option {name}"));
        }
        *slot = Some(
            args.next()
                .ok_or_else(|| format!("Missing {name}"))?
                .parse::<usize>()
                .map_err(|_| format!("Invalid {name}"))?,
        );
    }
    let samples = samples.unwrap_or(100);
    if !(1..=1000).contains(&samples)
        || actors.is_some_and(|count| !fixture::COUNTS.contains(&count))
    {
        return Err("Require --samples 1..1000 and --actors 8|32|64".into());
    }
    Ok((samples, actors))
}

fn measure(
    mut operation: impl FnMut() -> Result<(), String>,
    samples: usize,
) -> Result<Value, String> {
    for _ in 0..5 {
        operation()?;
    }
    let mut elapsed = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        operation()?;
        elapsed.push(started.elapsed().as_secs_f64() * 1000.);
    }
    let (result, calls, bytes) = allocation_counter::measure(&mut operation);
    result?;
    let mut sorted = elapsed.clone();
    sorted.sort_by(f64::total_cmp);
    let median = if sorted.len().is_multiple_of(2) {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.
    } else {
        sorted[sorted.len() / 2]
    };
    Ok(json!({"median_ms":median,"samples_ms":elapsed,
        "allocation_calls":calls,"requested_allocation_bytes":bytes}))
}

// Exact fixture component types. The borrowed path avoids only Value::clone;
// neither path executes semantic validation or shares decodes between entities.
fn decode(name: &str, value: &Value, owned: bool) -> Result<(), String> {
    macro_rules! typed {
        ($ty:ty) => {{
            let decoded = if owned {
                serde_json::from_value::<$ty>(value.clone())
            } else {
                <$ty>::deserialize(value)
            }
            .map_err(|error| error.to_string())?;
            black_box(decoded);
        }};
    }
    match name {
        "engine.transform3d@1" => typed!(Transform),
        "engine.sprite@1" => typed!(Sprite),
        SPRITE_ANIMATION => typed!(SpriteAnimation),
        SPRITE_ANIMATION_STATE => typed!(SpriteAnimationState),
        ANIMATION_OBSERVATIONS => typed!(AnimationObservations),
        GRID_MAP => typed!(GridMap),
        NAVIGATION_GRID2D => typed!(NavigationGrid2d),
        RIGID_BODY2D => typed!(RigidBody2d),
        COLLIDER2D => typed!(Collider2d),
        TOP_DOWN_CONTROLLER2D => typed!(TopDownController2d),
        TOP_DOWN_MOTOR2D => typed!(TopDownMotor2d),
        NAVIGATION_AGENT2D => typed!(NavigationAgent2d),
        NAVIGATION_AGENT_STATE2D => typed!(NavigationAgentState2d),
        _ => return Err(format!("Unrecognized fixture component {name}")),
    }
    Ok(())
}

fn measure_serialization<T: Component + Serialize>(
    world: &EngineWorld,
    scene: &Scene,
    name: &str,
    samples: usize,
) -> Result<Value, String> {
    // Resolve actual ECS references once, outside timing. No reconstructed or
    // cloned typed value participates in the measured encoding operation.
    let mut values = Vec::new();
    let mut json_bytes = 0;
    for (id, entity) in &scene.entities {
        let Some(expected) = entity.components.get(name) else {
            continue;
        };
        let value = world
            .get::<T>(id)
            .ok_or_else(|| format!("Missing typed {name} on {id}"))?;
        let encoded = serde_json::to_value(value).map_err(|error| error.to_string())?;
        let expected_bytes = serde_json::to_vec(expected).map_err(|error| error.to_string())?;
        if serde_json::to_vec(&encoded).map_err(|error| error.to_string())? != expected_bytes {
            return Err(format!(
                "Typed encoding differs from live scene for {name} on {id}"
            ));
        }
        json_bytes += expected_bytes.len();
        values.push(value);
    }
    let encoding = measure(
        || {
            for value in &values {
                let encoded =
                    serde_json::to_value(black_box(*value)).map_err(|error| error.to_string())?;
                // Include destruction, matching the temporary scene's lifetime
                // in EngineWorld::validate. Checks and JSON bytes stay untimed.
                black_box(encoded);
            }
            Ok(())
        },
        samples,
    )?;
    Ok(
        json!({"instances":values.len(),"compact_json_bytes":json_bytes,
        "exact_scene_values_equal":true,"to_value":encoding}),
    )
}

fn component_serialization(
    world: &EngineWorld,
    scene: &Scene,
    name: &str,
    samples: usize,
) -> Result<Value, String> {
    macro_rules! typed {
        ($ty:ty) => {
            measure_serialization::<$ty>(world, scene, name, samples)
        };
    }
    match name {
        "engine.transform3d@1" => typed!(Transform),
        "engine.sprite@1" => typed!(Sprite),
        SPRITE_ANIMATION => typed!(SpriteAnimation),
        SPRITE_ANIMATION_STATE => typed!(SpriteAnimationState),
        ANIMATION_OBSERVATIONS => typed!(AnimationObservations),
        GRID_MAP => typed!(GridMap),
        NAVIGATION_GRID2D => typed!(NavigationGrid2d),
        RIGID_BODY2D => typed!(RigidBody2d),
        COLLIDER2D => typed!(Collider2d),
        TOP_DOWN_CONTROLLER2D => typed!(TopDownController2d),
        TOP_DOWN_MOTOR2D => typed!(TopDownMotor2d),
        NAVIGATION_AGENT2D => typed!(NavigationAgent2d),
        NAVIGATION_AGENT_STATE2D => typed!(NavigationAgentState2d),
        _ => Err(format!("Unrecognized fixture component {name}")),
    }
}

fn run() -> Result<Value, String> {
    let (samples, selected) = options()?;
    let mut trials = Vec::new();
    for count in fixture::COUNTS {
        if selected.is_some_and(|selected| selected != count) {
            continue;
        }
        let mut engine = fixture::engine(count)?;
        engine.advance(16, InputState::default())?;
        let original = fixture::observe(&engine)?;
        let scene = engine.world().scene()?;
        let registry = engine.model_registry();
        let expected_diagnostics = scene.validate_with_registry(registry);
        if !expected_diagnostics.is_empty() {
            return Err(format!("Invalid frozen scene: {expected_diagnostics:?}"));
        }
        let encoding = measure(
            || {
                let encoded = engine.world().scene()?;
                black_box(encoded);
                Ok(())
            },
            samples,
        )?;
        let model = measure(
            || {
                let diagnostics = scene.validate_with_registry(registry);
                if diagnostics != expected_diagnostics {
                    return Err("Changed ordered model diagnostics".into());
                }
                black_box(diagnostics);
                Ok(())
            },
            samples,
        )?;
        let world = measure(|| engine.world().validate(), samples)?;
        let restore_validator_count = engine.restore_validator_count();
        let mut restore_validators = Vec::with_capacity(restore_validator_count);
        for index in 0..restore_validator_count {
            let observation = measure(|| engine.validate_restore_validator(index), samples)?;
            // The state/checkpoint comparison is outside every timing and
            // allocation sample. It also runs ordinary complete validation.
            if fixture::observe(&engine)? != original {
                return Err(format!(
                    "Restore validator {index} changed complete frozen state"
                ));
            }
            restore_validators
                .push(json!({"index":index,"result":"passed","observation":observation}));
        }
        let restore_pass = measure(
            || {
                for index in 0..restore_validator_count {
                    engine.validate_restore_validator(index)?;
                }
                Ok(())
            },
            samples,
        )?;
        if fixture::observe(&engine)? != original {
            return Err("Complete restore-validation pass changed frozen state".into());
        }
        let mut components: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for entity in scene.entities.values() {
            for (name, value) in &entity.components {
                components.entry(name).or_default().push(value);
            }
        }
        let mut component_samples = BTreeMap::new();
        for (name, values) in components {
            let serialization = component_serialization(engine.world(), &scene, name, samples)?;
            let registered = measure(
                || {
                    for value in &values {
                        let diagnostics = registry.validate_component(name, black_box(value));
                        if !diagnostics.is_empty() {
                            return Err(format!("{name}: {diagnostics:?}"));
                        }
                        black_box(diagnostics);
                    }
                    Ok(())
                },
                samples,
            )?;
            let mut decodes = Vec::new();
            for owned in [false, true] {
                decodes.push(measure(
                    || {
                        for value in &values {
                            decode(name, black_box(value), owned)?;
                        }
                        Ok(())
                    },
                    samples,
                )?);
            }
            component_samples.insert(
                name.to_owned(),
                json!({"instances":values.len(),
                "serialization":serialization,
                "standalone_registered_validation":registered,
                "borrowed_decode":decodes[0],"clone_and_decode":decodes[1]}),
            );
        }
        if fixture::observe(&engine)? != original || engine.world().scene()? != scene {
            return Err("Read-only attribution changed complete state".into());
        }
        let checkpoint_json =
            serde_json::to_vec(&engine.checkpoint()?).map_err(|error| error.to_string())?;
        let checkpoint =
            serde_json::from_slice(&checkpoint_json).map_err(|error| error.to_string())?;
        let mut restored =
            fixture::builder(count)?.restore_checkpoint(fixture::scene(), checkpoint)?;
        if fixture::observe(&restored)? != original {
            return Err("JSON checkpoint restore changed complete frozen state".into());
        }
        for tick in 17..=fixture::TICKS {
            engine.step(InputState::default())?;
            restored.step(InputState::default())?;
            if fixture::observe(&engine)? != fixture::observe(&restored)? {
                return Err(format!("Save continuation mismatch at tick {tick}"));
            }
        }
        let assertions = fixture::validate(&engine, count)?;
        trials.push(json!({"actors":count,"tick":16,"scene_encoding":encoding,
            "model_validation":model,"world_validation_inclusive":world,
            "restore_validation":{"callback_count":restore_validator_count,"ordered_pass_inclusive":restore_pass,"callbacks":restore_validators},
            "components":component_samples,"frozen_state_hash":canonical_hash(&original)?,"frozen_state":original,
            "final_state":fixture::observe(&engine)?,"assertions":assertions}));
    }
    Ok(
        json!({"passed":true,"profile":if cfg!(debug_assertions){"debug"}else{"release"},
        "samples":samples,"trials":trials,
        "scope":"Native CPU attribution on immutable tick16 of unchanged composition fixture. Five warmups per operation. Elapsed samples and one allocation sample are separate; requested bytes are not live memory. Each component operation covers every instance of that type. Per-component serialization uses actual ECS references resolved before timing; to_value and output destruction are timed, while exact serialized scene-value comparison and compact JSON byte counts are outside timing. Per-component serialization excludes wire-number checks, membership lookup, document maps/labels and their destruction, so it does not sum to full scene encoding. World validation includes scene encoding, model validation and runtime invariants; do not add inclusive rows. Restore rows invoke actual callbacks by their registration indices on this exact engine; no stable function names are inferred. The ordered restore pass includes those callbacks in normal order; isolated rows do not sum exactly to the pass because cache effects differ. Complete snapshot/checkpoint guards after each callback's measurement and after the pass are outside timing and allocation counting. Standalone component validation includes registered semantic and asset checks, but does not use model context decode sharing, so its totals do not represent the corresponding model loop cost. Explicit borrowed/clone decodes are isolated type decodes, without semantic checks or within-call sharing. Every trial compares complete frozen state before/after, restores a JSON-roundtripped checkpoint exactly, and compares complete restored continuation through tick72. No renderer or device claim."}),
    )
}

fn main() {
    match run() {
        Ok(report) => println!("{report}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
