//! Native allocation probe on the eight prefab instances in the existing Workshop scene.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
use engine_core::EngineBuilder;
use engine_features::{
    FeaturesPlugin, PREFAB_INSTANCE, PrefabLink, prefab_entity_id, validate_prefab_link,
};
use serde::Serialize;
use serde_json::{Value, json};

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

#[derive(Serialize)]
struct Allocations {
    calls: usize,
    bytes: usize,
}

fn measure<T>(run: impl FnOnce() -> T) -> (T, Allocations) {
    let (value, calls, bytes) = allocation_counter::measure(run);
    (value, Allocations { calls, bytes })
}

fn main() {
    let scene: Value = serde_json::from_str(include_str!(
        "../../../examples/workshop-game/scenes/main.scene.json"
    ))
    .unwrap();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let scene_links: Vec<_> = scene["entities"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|entity| entity["components"].get(PREFAB_INSTANCE))
        .collect();
    let links: Vec<PrefabLink> = scene_links
        .iter()
        .map(|&value| serde_json::from_value(value.clone()).unwrap())
        .collect();
    let mappings: usize = links.iter().map(|link| link.entity_map.len()).sum();
    assert!(
        mappings > 0,
        "Workshop must exercise prefab identity derivation"
    );
    let (valid, typed_cost) = measure(|| links.iter().try_for_each(validate_prefab_link));
    valid.unwrap();
    let (valid, registered_cost) = measure(|| {
        scene_links.iter().all(|value| {
            builder
                .model_registry()
                .validate_component(PREFAB_INSTANCE, value)
                .is_empty()
        })
    });
    assert!(valid);
    let (valid, derive_cost) = measure(|| {
        links.iter().all(|link| {
            link.entity_map.iter().all(|(local, world)| {
                prefab_entity_id(&link.template_id, &link.instance_id, local).as_ref() == Ok(world)
            })
        })
    });
    assert!(valid);
    // The public API returns an owned ID. Parsing and checking its inputs need no heap space.
    assert_eq!(derive_cost.calls, mappings);
    println!(
        "{}",
        json!({
            "prefab_instances": links.len(),
            "mapped_entities": mappings,
            "typed_validation": typed_cost,
            "registered_validation": registered_cost,
            "public_id_derivation": derive_cost,
        })
    );
}
