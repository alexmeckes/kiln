//! Native measurement of declared asset paths on existing Workshop materials.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
use engine_model::{Scene, default_registry};
use serde_json::{Value, json};

fn main() -> Result<(), String> {
    const MATERIAL: &str = "engine.material@1";
    let source = include_str!("../../../examples/workshop-game/scenes/main.scene.json");
    let scene: Scene = serde_json::from_str(source).map_err(|e| e.to_string())?;
    let registry = default_registry();
    let original: Vec<_> = scene
        .entities
        .into_values()
        .filter_map(|mut e| e.components.remove(MATERIAL))
        .collect();
    assert!(
        !original.is_empty(),
        "Workshop must contain authored materials"
    );
    // Empty optional inputs return an empty Vec without allocating a path or output.
    // Keep this gate independent of how many textured meshes the game authors add.
    for absent in [json!({}), json!({"color_texture": null})] {
        let (references, calls, _) =
            allocation_counter::measure(|| registry.component_asset_references(MATERIAL, &absent));
        assert!(
            references
                .map_err(|errors| format!("{errors:?}"))?
                .is_empty()
        );
        assert_eq!(calls, 0, "absent optional asset fields allocated");
    }
    let mut rows = Vec::new();
    for mode in ["authored", "null", "textured", "invalid"] {
        let mut materials = original.clone();
        for material in &mut materials {
            match mode {
                "null" => material["color_texture"] = Value::Null,
                "textured" => material["color_texture"] = json!("ab".repeat(32)),
                "invalid" => material["color_texture"] = json!("bad"),
                _ => {}
            }
        }
        let validate = || {
            materials
                .iter()
                .map(|v| registry.validate_component(MATERIAL, v))
                .collect::<Vec<_>>()
        };
        let resolve = || {
            materials
                .iter()
                .map(|v| registry.component_asset_references(MATERIAL, v))
                .collect::<Vec<_>>()
        };
        let expected_validation = validate();
        let expected_resolution = resolve();
        assert!(
            expected_validation
                .iter()
                .all(|v| v.is_empty() == (mode != "invalid"))
        );
        assert!(
            expected_resolution
                .iter()
                .all(|v| v.is_ok() == (mode != "invalid"))
        );
        let (validation, validation_calls, validation_bytes) =
            allocation_counter::measure(validate);
        let (resolution, resolution_calls, resolution_bytes) = allocation_counter::measure(resolve);
        assert_eq!(validation, expected_validation);
        assert_eq!(resolution, expected_resolution);
        rows.push(
            json!({
                "mode": mode,
                "materials": materials.len(),
                "validation": {"allocation_calls": validation_calls, "requested_bytes": validation_bytes},
                "resolution": {"allocation_calls": resolution_calls, "requested_bytes": resolution_bytes},
            }),
        );
    }
    println!("{}", json!(rows));
    Ok(())
}
