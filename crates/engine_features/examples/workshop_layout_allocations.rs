//! Compare complete authored Workshop layout results and allocation costs.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
use engine_features::{UI, UI_LAYOUT, UiLayoutRequest, resolve_ui_layout};
use engine_model::Scene;
use serde_json::json;

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn stress_scene(original: &Scene, wide: bool) -> Scene {
    let mut scene = original.clone();
    let mut template = original
        .entities
        .values()
        .find(|e| e.components.contains_key(UI))
        .unwrap()
        .clone();
    template.parent = None;
    template.components.retain(|kind, _| kind == UI);
    scene.entities.clear();
    let count = if wide { 256 } else { 32 };
    let id = |i: usize| format!("a0000000-0000-4000-8000-{i:012}");
    for i in 0..count {
        let parent = if i == 0 {
            None
        } else if wide {
            Some(id(0))
        } else {
            Some(id(i - 1))
        };
        let mut entity = template.clone();
        entity.components.insert(
            UI_LAYOUT.to_owned(),
            json!({"parent":parent,"order":(i*17)%19}),
        );
        scene.entities.insert(id(i), entity);
    }
    scene
}

fn main() -> Result<(), String> {
    let original: Scene = serde_json::from_str(include_str!(
        "../../../examples/workshop-game/scenes/main.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    let mut results = Vec::new();
    for (name, scene) in [
        ("wide", stress_scene(&original, true)),
        ("deep", stress_scene(&original, false)),
        ("workshop", original),
    ] {
        for viewport in [[800.0, 600.0], [360.0, 640.0]] {
            let request = UiLayoutRequest {
                device: None,
                viewport,
                scroll: Default::default(),
            };
            // Measure a warm query, after any one-time text initialization.
            let expected = resolve_ui_layout(&scene, &request)?;
            let (report, calls, bytes) =
                allocation_counter::measure(|| resolve_ui_layout(&scene, &request));
            let report = report?;
            assert_eq!(report, expected);
            results.push(json!({
                "scene": name,
                "elements": report.elements.len(),
                "viewport": viewport,
                "allocation_calls": calls,
                "requested_bytes": bytes,
                "layout_digest": engine_core::canonical_hash(&report)?,
            }));
        }
    }
    println!("{}", json!(results));
    Ok(())
}
