//! Native release diagnostic. Keep executable pairs and compare complete results.
use engine_core::{Engine, EngineBuilder, EntityBatch, InputState, Transform};
use engine_features::FeaturesPlugin;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, hint::black_box, path::Path, time::Instant};
fn scene(count: usize) -> Scene {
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
                        parent: None,
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [i as f32, 0., 0.],
                                ..Default::default()
                            }),
                        )]),
                    },
                )
            })
            .collect(),
    }
}
fn stats(mut values: Vec<f64>) -> Value {
    values.sort_by(f64::total_cmp);
    json!({"median_ms":values[values.len()/2],"p95_ms":values[(values.len()-1)*95/100],"samples_ms":values})
}
fn measure(mut f: impl FnMut(), warmup: usize, iterations: usize) -> Value {
    for _ in 0..warmup {
        f();
    }
    stats(
        (0..iterations)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed().as_secs_f64() * 1000.
            })
            .collect(),
    )
}
fn edited(engine: &Engine) -> Engine {
    engine
        .edited_candidate(|w| {
            let id = "bb000000-0000-4000-8000-000000000000";
            let mut replacement = w.scene()?.entities[id].clone();
            replacement.label = "Replaced label".into();
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(id.into(), replacement)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap()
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
    for count in [1, 100, 1000] {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let registered_components = builder.model_registry().catalog()["components"]
            .as_object()
            .unwrap()
            .len();
        let mut engine = builder.build(scene(count), 31).unwrap();
        let scene_projection = measure(
            || {
                black_box(engine.world().scene().unwrap());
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
        let mut phases: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for _ in 0..30 {
            let clock = Instant::now();
            let (result, p) = engine.step_profiled(InputState::default(), &mut || {
                clock.elapsed().as_secs_f64() * 1000.
            });
            result.unwrap();
            assert!(p.clock_valid);
            for phase in p.phases.into_iter().chain(p.systems) {
                phases
                    .entry(phase.name)
                    .or_default()
                    .push(phase.duration_ms);
            }
        }
        let phases: BTreeMap<_, _> = phases.into_iter().map(|(n, v)| (n, stats(v))).collect();
        // Serialization and disk writes are deliberately outside timing regions.
        fs::write(out.join(format!("{count}.state.json")),serde_json::to_vec(&json!({"snapshot":engine.snapshot().unwrap(),"checkpoint":engine.checkpoint().unwrap(),"edited_checkpoint":edited(&engine).checkpoint().unwrap()})).unwrap()).unwrap();
        results.insert(count.to_string(),json!({"registered_components":registered_components,"scene_projection":scene_projection,"checkpoint":checkpoint,"edited_candidate":batch,"complete_tick":complete_tick,"profiled_phases":phases}));
    }
    fs::write(out.join("report.json"),serde_json::to_vec_pretty(&json!({"scope":"native release, sparse entities with FeaturesPlugin, no GPU/device or transport timing","results":results})).unwrap()).unwrap();
}
