//! Native release diagnostic. Keep executable pairs and compare complete results.
use engine_core::{Engine, EngineBuilder, EntityBatch, InputState, Transform};
use engine_features::FeaturesPlugin;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, hint::black_box, path::Path, time::Instant};
fn scene(count: usize, hierarchy: bool) -> Scene {
    Scene {
        schema_version: 1,
        id: "bb000000-0000-4000-8000-999999999999".into(),
        label: "Sparse runtime performance fixture".into(),
        entities: (0..count)
            .map(|i| {
                (
                    format!("bb000000-0000-4000-8000-{i:012}"),
                    EntityDef {
                        label: format!("Entity {i}"),
                        // Independent sixteen-node chains, ordered child before parent.
                        parent: (hierarchy && i % 16 != 15 && i + 1 < count)
                            .then(|| format!("bb000000-0000-4000-8000-{:012}", i + 1)),
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [i as f32 * 0.071, -0.31, 0.0023],
                                rotation: [0.031, -0.041, 0.021, 0.9984563],
                                scale: [1.031, 0.979, 1.017],
                            }),
                        )]),
                    },
                )
            })
            .collect(),
    }
}
fn timing_summary(mut values: Vec<f64>) -> Value {
    values.sort_by(f64::total_cmp);
    json!({
        "median_ms": values[values.len() / 2],
        "p95_ms": values[(values.len() - 1) * 95 / 100],
        "samples_ms": values,
    })
}
fn measure(mut f: impl FnMut(), warmup: usize, iterations: usize) -> Value {
    for _ in 0..warmup {
        f();
    }
    timing_summary(
        (0..iterations)
            .map(|_| {
                let started = Instant::now();
                f();
                started.elapsed().as_secs_f64() * 1000.
            })
            .collect(),
    )
}
fn edited(engine: &Engine) -> Engine {
    engine
        .edited_candidate(|world| {
            let id = "bb000000-0000-4000-8000-000000000000";
            let mut replacement = world.scene()?.entities[id].clone();
            replacement.label = "Replaced label".into();
            world.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(id.into(), replacement)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap()
}
// Profile separately so instrumentation does not affect ordinary tick samples.
fn profile_ticks(engine: &mut Engine) -> BTreeMap<String, Value> {
    let mut phases: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for _ in 0..30 {
        let clock = Instant::now();
        let (result, profile) = engine.step_profiled(InputState::default(), &mut || {
            clock.elapsed().as_secs_f64() * 1000.
        });
        result.unwrap();
        assert!(profile.clock_valid);
        for phase in profile.phases.into_iter().chain(profile.systems) {
            phases
                .entry(phase.name)
                .or_default()
                .push(phase.duration_ms);
        }
    }
    phases
        .into_iter()
        .map(|(name, samples)| (name, timing_summary(samples)))
        .collect()
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert!(
        args.len() == 3 && args[1] == "--output",
        "Usage: runtime_hotpaths_bench --output NEW_DIRECTORY"
    );
    let out = Path::new(&args[2]);
    fs::create_dir(out).expect("Fresh output directory required");
    let mut results = BTreeMap::new();
    for (name, count, hierarchy) in [
        ("1", 1, false),
        ("100", 100, false),
        ("1000", 1000, false),
        ("1000_hierarchy", 1000, true),
    ] {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let registered_components = builder.model_registry().catalog()["components"]
            .as_object()
            .unwrap()
            .len();
        let mut engine = builder.build(scene(count, hierarchy), 31).unwrap();
        let scene_projection = measure(
            || {
                black_box(engine.world().scene().unwrap());
            },
            10,
            100,
        );
        let presentation = measure(
            || {
                black_box(engine.world().presentation().unwrap());
            },
            10,
            100,
        );
        let checkpoint = measure(
            || {
                black_box(engine.checkpoint().unwrap());
            },
            3,
            20,
        );
        let batch = measure(
            || {
                black_box(edited(&engine));
            },
            3,
            20,
        );
        let complete_tick = measure(|| engine.step(InputState::default()).unwrap(), 10, 100);
        let phases = profile_ticks(&mut engine);
        // Serialization and disk writes are deliberately outside timing regions.
        let state = json!({
            "snapshot": engine.snapshot().unwrap(),
            "checkpoint": engine.checkpoint().unwrap(),
            "edited_checkpoint": edited(&engine).checkpoint().unwrap(),
        });
        fs::write(
            out.join(format!("{name}.state.json")),
            serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();
        results.insert(
            name.to_string(),
            json!({
                "presentation": presentation,
                "registered_components": registered_components,
                "scene_projection": scene_projection,
                "checkpoint": checkpoint,
                "edited_candidate": batch,
                "complete_tick": complete_tick,
                "profiled_phases": phases,
            }),
        );
    }
    let report = json!({
        "scope": "native release, flat and sixteen-deep transformed entities with FeaturesPlugin, no GPU/device or transport timing",
        "results": results,
    });
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
}
