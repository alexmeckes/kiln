//! Measure declared nested asset references in the existing Workshop styles and theme.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
use engine_core::EngineBuilder;
use engine_features::{UI_STYLE, UI_THEME, UiTypesPlugin};
use engine_model::Scene;
use serde_json::{Value, json};

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn main() -> Result<(), String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(UiTypesPlugin)?;
    let registry = builder.model_registry();
    let source: Scene = serde_json::from_str(include_str!(
        "../../../examples/workshop-game/scenes/main.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    let mut results = Vec::new();
    for (name, rule_pointer, instances) in [
        (UI_STYLE, "/overrides", 3),
        (UI_THEME, "/styles/workshop", 1),
    ] {
        let texture_pointer = format!("{rule_pointer}/normal/face_image/texture");
        let originals: Vec<_> = source
            .entities
            .values()
            .filter_map(|e| e.components.get(name))
            .cloned()
            .collect();
        assert_eq!(originals.len(), instances);
        for mode in ["authored", "null", "face", "invalid"] {
            let mut values = originals.clone();
            if mode != "authored" {
                for row in &mut values {
                    let rule = row.pointer_mut(rule_pointer).expect("Workshop style rule");
                    rule["normal"]["face_image"] = if mode == "null" {
                        Value::Null
                    } else {
                        let texture = if mode == "invalid" {
                            "bad".into()
                        } else {
                            "cd".repeat(32)
                        };
                        json!({"size":[4,4], "source":[0,0,4,4], "texture":texture})
                    };
                }
            }
            let validate = || {
                values
                    .iter()
                    .map(|v| registry.validate_component(name, v))
                    .collect::<Vec<_>>()
            };
            let resolve = || {
                values
                    .iter()
                    .map(|v| registry.component_asset_references(name, v))
                    .collect::<Vec<_>>()
            };
            let expected_validation = validate();
            let expected_resolution = resolve();
            assert!(
                expected_validation
                    .iter()
                    .all(|v| v.is_empty() == (mode != "invalid"))
            );
            for r in &expected_resolution {
                if mode == "invalid" {
                    assert_eq!(r.as_ref().unwrap_err()[0].code, "invalid_asset_id");
                } else {
                    let refs = r.as_ref().unwrap();
                    assert_eq!(refs.len(), usize::from(mode == "face"));
                    if let Some(reference) = refs.first() {
                        assert_eq!(reference.field, texture_pointer);
                    }
                }
            }
            let (checked, calls, bytes) = allocation_counter::measure(validate);
            let (resolved, resolve_calls, resolve_bytes) = allocation_counter::measure(resolve);
            assert_eq!(checked, expected_validation);
            assert_eq!(resolved, expected_resolution);
            results.push(json!({
                "component": name, "mode": mode, "instances": values.len(),
                "validation": {"allocation_calls": calls, "requested_bytes": bytes},
                "collection": {"allocation_calls": resolve_calls, "requested_bytes": resolve_bytes},
            }));
        }
    }
    println!("{}", json!(results));
    Ok(())
}
