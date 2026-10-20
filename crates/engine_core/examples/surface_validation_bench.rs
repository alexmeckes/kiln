//! Isolated whole-tick and scene-validation costs with repeated surface parameters.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene, SurfaceDefinition};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn main() -> Result<(), String> {
    if std::env::args().any(|arg| arg == "--component") {
        return component_comparison();
    }
    let mut cases = Vec::new();
    for count in [260, 1000] {
        for surfaces in [false, true] {
            let scene = Scene {
                schema_version: 1,
                id: "92000000-0000-4000-8000-000000000000".into(),
                label: "Surface validation fixture".into(),
                entities: (0..count).map(|index| {
                    let mut components = BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        ("engine.shape@1".into(), json!({"kind":"box","color":[0.5,0.5,0.5]})),
                    ]);
                    if surfaces {
                        components.insert("engine.surface@1".into(), json!({
                            "program":"a".repeat(64),
                            "parameters":{"boost":1.+(index%4) as f32, "tint":[0.25,0.5,0.75],"cutoff":0.5,"bands":4}
                        }));
                    }
                    (format!("91000000-0000-4000-8000-{index:012}"), EntityDef {
                        label: format!("Surface {index}"), parent: None, components,
                    })
                }).collect(),
            };
            let mut engine = EngineBuilder::new().build(scene.clone(), 1)?;
            engine.advance(5, InputState::default())?;
            let mut ticks = Vec::new();
            let mut validations = Vec::new();
            for _ in 0..100 {
                let start = Instant::now();
                engine.step(InputState::default())?;
                ticks.push(start.elapsed().as_secs_f64() * 1000.);
                let start = Instant::now();
                let diagnostics = scene.validate_with_registry(engine.model_registry());
                validations.push(start.elapsed().as_secs_f64() * 1000.);
                if !diagnostics.is_empty() {
                    return Err(format!("{diagnostics:?}"));
                }
            }
            ticks.sort_by(f64::total_cmp);
            validations.sort_by(f64::total_cmp);
            cases.push(json!({"entities":count,"surfaces":surfaces,"samples":100,
                "tick_median_ms":ticks[50],"validation_median_ms":validations[50],
                "checkpoint":engine.checkpoint()?.checksum}));
        }
    }
    println!(
        "{}",
        json!({"scope":"Complete CPU tick and separate immutable scene validation, no GPU", "cases":cases})
    );
    Ok(())
}

fn component_comparison() -> Result<(), String> {
    let current = engine_model::builtin_registry();
    let mut baseline = current.clone();
    let mut descriptor = current.catalog()["components"]["engine.surface@1"].clone();
    let references = descriptor
        .as_object_mut()
        .unwrap()
        .remove("asset_references")
        .unwrap();
    baseline.remove("engine.surface@1");
    baseline.register::<SurfaceDefinition>(
        "engine.surface@1",
        descriptor,
        SurfaceDefinition::validate,
    )?;
    baseline.register_component_asset_references(
        "engine.surface@1",
        serde_json::from_value(references).map_err(|error| error.to_string())?,
    )?;
    if baseline.catalog() != current.catalog() {
        return Err("Surface comparison changed the registered contract".into());
    }
    let sources: Vec<_> = (0..4)
        .map(|i| {
            json!({
                "program":"a".repeat(64),
                "parameters":{"boost":1.+i as f32,"tint":[0.25,0.5,0.75],"cutoff":0.5,"bands":4}
            })
        })
        .collect();
    let mut samples = [Vec::new(), Vec::new()];
    for pass in 0..12 {
        for index in if pass % 2 == 0 { [0, 1] } else { [1, 0] } {
            let registry = [&baseline, &current][index];
            let start = Instant::now();
            for n in 0..10_000 {
                let result = registry
                    .validate_component("engine.surface@1", std::hint::black_box(&sources[n % 4]));
                if !result.is_empty() {
                    return Err(format!("{result:?}"));
                }
            }
            samples[index].push(start.elapsed().as_secs_f64() * 1e9 / 10_000.);
        }
    }
    for times in &mut samples {
        times.sort_by(f64::total_cmp);
    }
    println!(
        "{}",
        json!({"scope":"Same-process alternating registered component admission, including typed asset references; no whole-frame claim",
        "samples":12,"calls_per_sample":10000,"baseline_median_ns":samples[0][6],"candidate_median_ns":samples[1][6]})
    );
    Ok(())
}
