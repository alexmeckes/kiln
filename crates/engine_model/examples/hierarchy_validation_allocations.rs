//! Count allocations in scene validation with isolated Workshop hierarchy data.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;

use engine_model::{ComponentRegistry, Scene};
use serde_json::{Value, json};

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn measure(name: &str, scene: &Scene, registry: &ComponentRegistry) -> Value {
    let (diagnostics, calls, bytes) =
        allocation_counter::measure(|| scene.validate_with_registry(registry));
    json!({
        "shape": name,
        "entities": scene.entities.len(),
        "parent_links": scene.entities.values().filter(|e| e.parent.is_some()).count(),
        "diagnostics": diagnostics,
        "allocation_calls": calls,
        "requested_bytes": bytes,
    })
}

fn main() -> Result<(), serde_json::Error> {
    let mut scene: Scene = serde_json::from_str(include_str!(
        "../../../examples/workshop-game/scenes/main.scene.json"
    ))?;
    // Keep the actual IDs, parents and labels. Component decoding is measured separately.
    for entity in scene.entities.values_mut() {
        entity.components.clear();
    }
    let registry = ComponentRegistry::new();
    let mut results = vec![measure("workshop", &scene, &registry)];
    let ids: Vec<_> = scene.entities.keys().cloned().collect();
    for entity in scene.entities.values_mut() {
        entity.parent = None;
    }
    results.push(measure("roots", &scene, &registry));
    for (index, pair) in ids.windows(2).enumerate() {
        scene.entities.get_mut(&pair[1]).unwrap().parent = Some(ids[index / 2].clone());
    }
    results.push(measure("branching", &scene, &registry));
    for index in 0..ids.len() {
        scene.entities.get_mut(&ids[index]).unwrap().parent = ids.get(index + 1).cloned();
    }
    results.push(measure("chain", &scene, &registry));
    scene.entities.get_mut(ids.last().unwrap()).unwrap().parent = Some(ids[0].clone());
    results.push(measure("cycle", &scene, &registry));
    assert!(results[..4].iter().all(|r| r["diagnostics"] == json!([])));
    assert_eq!(results[4]["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(results[4]["diagnostics"][0]["code"], "hierarchy_cycle");
    println!("{}", json!(results));
    Ok(())
}
