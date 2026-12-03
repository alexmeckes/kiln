//! Measure a repeated public seek on the same linear track with sparse or dense keys.
//! Snapshot serialization, validation and fixture construction are outside the counter.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{EngineBuilder, Transform};
use engine_features::{ANIMATION, AnimationPlugin, seek_animation};
use engine_model::Scene;
use serde_json::json;

const ENTITY: &str = "70000000-0000-4000-8000-000000000001";
const DURATION: u32 = 2047;
const SAMPLES: u32 = 64;

fn measure(keys: Vec<u32>) -> Result<(usize, usize), String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(AnimationPlugin)?;
    let keys: Vec<_> = keys
        .into_iter()
        .map(|tick| json!({"tick":tick,"value":[tick,0,0]}))
        .collect();
    let authored = json!({
        "schema_version": 1,
        "id": "70000000-0000-4000-8000-000000000000",
        "label": "Sample allocation check",
        "entities": {
            ENTITY: {
                "label": "Target",
                "parent": null,
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    ANIMATION: {
                        "duration_ticks": DURATION,
                        "tracks": [{"property": "translation", "keys": keys}]
                    }
                }
            }
        }
    });
    let scene = Scene::from_json_with_registry(&authored.to_string(), builder.model_registry())
        .map_err(|diagnostics| format!("{diagnostics:?}"))?;
    let run = builder.build(scene, 7)?;
    let mut counts = (0, 0);
    run.edited_candidate(|world| {
        let (result, calls, bytes) = allocation_counter::measure(|| {
            for index in 0..SAMPLES {
                let tick = index * 31;
                seek_animation(world, ENTITY, tick)?;
                let x = world.get::<Transform>(ENTITY).unwrap().translation[0];
                if (x - tick as f32).abs() > 0.001 {
                    return Err(format!("Sampled {x} at tick {tick}"));
                }
            }
            Ok(())
        });
        counts = (calls, bytes);
        result
    })?;
    Ok(counts)
}
fn main() -> Result<(), String> {
    let sparse = measure(vec![0, DURATION])?;
    let dense = measure((0..=DURATION).collect())?;
    println!(
        "{}",
        json!({
            "seeks": SAMPLES,
            "sparse": {"keys": 2, "allocation_calls": sparse.0, "bytes_requested": sparse.1},
            "dense": {"keys": DURATION + 1, "allocation_calls": dense.0, "bytes_requested": dense.1}
        })
    );
    assert_eq!(
        dense, sparse,
        "Seek allocation cost grew with authored key count"
    );
    Ok(())
}
