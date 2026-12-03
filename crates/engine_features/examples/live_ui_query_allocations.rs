//! Warm layout and input allocations on the engine's existing controls fixture.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;

use engine_core::{EngineBuilder, InputState};
use engine_features::{
    FeaturesTypesPlugin, UiControlSample, UiInputSample, UiLayoutRequest, map_world_ui_input,
    resolve_world_ui_layout,
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn measure(scene: Scene, sample: &UiInputSample) -> Result<Value, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin)?;
    let mut game = builder.build(scene, 17)?;
    game.advance(2, InputState::default())?;
    let request = UiLayoutRequest {
        device: None,
        viewport: [320., 568.],
        scroll: Default::default(),
    };
    let checkpoint = game.checkpoint()?;
    let layout = || resolve_world_ui_layout(game.world(), &request);
    let input = || map_world_ui_input(game.world(), sample);
    let expected_layout = layout()?;
    let expected_input = input()?;
    let (report, layout_calls, layout_bytes) = allocation_counter::measure(layout);
    let (actions, input_calls, input_bytes) = allocation_counter::measure(input);
    assert_eq!(report?, expected_layout);
    assert_eq!(actions?, expected_input);
    assert_eq!(game.checkpoint()?, checkpoint);
    Ok(json!({
        "elements": expected_layout.elements.len(),
        "layout": {"allocation_calls": layout_calls, "requested_bytes": layout_bytes},
        "input": {"allocation_calls": input_calls, "requested_bytes": input_bytes},
    }))
}

fn main() -> Result<(), String> {
    let mut controls: Scene = serde_json::from_str(include_str!("../../../examples/ui.scene.json"))
        .map_err(|e| e.to_string())?;
    let sample = UiInputSample {
        controls: vec![
            UiControlSample {
                entity: "41000000-0000-4000-8000-000000000041".into(),
                value: [0.37, 0.71],
            },
            UiControlSample {
                entity: "41000000-0000-4000-8000-000000000042".into(),
                value: [1., 0.],
            },
        ],
    };
    let mut absent = controls.clone();
    absent.entities.clear();
    for i in 0..512 {
        absent.entities.insert(
            format!("b0000000-0000-4000-8000-{i:012}"),
            EntityDef {
                label: format!("Inert {i}"),
                parent: None,
                components: Default::default(),
            },
        );
    }
    let authored = measure(controls.clone(), &sample)?;
    controls.entities.extend(absent.entities.clone());
    let sparse = measure(controls, &sample)?;
    let absent = measure(absent, &UiInputSample::default())?;
    println!(
        "{}",
        json!({"authored": authored, "sparse": sparse, "absent": absent})
    );
    Ok(())
}
