//! Engine-only switch/sequence/timer composition in XY and XYZ presentation.
use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use engine_model::Scene;
use serde_json::{Value, json};

pub const SWITCH: &str = "b7000000-0000-4000-8000-000000000001";
pub const DOOR: &str = "b7000000-0000-4000-8000-000000000002";
pub const SEQUENCE_OWNER: &str = "b7000000-0000-4000-8000-000000000003";
pub const OBSERVER: &str = "b7000000-0000-4000-8000-000000000004";
pub fn literal(kind: &str, value: Value) -> Value {
    json!({"kind":"literal","value":{"type":kind,"value":value}})
}
pub fn scene(two_dimensional: bool) -> Scene {
    let door = if two_dimensional {
        json!({"engine.sprite@1":{"texture":"a".repeat(64),"tint":[0.2,0.6,1,1],"size":[1,2]}})
    } else {
        json!({"engine.shape@1":{"kind":"box","color":[0.2,0.6,1]}})
    };
    let destination = if two_dimensional {
        json!([0, 2, 0])
    } else {
        json!([0, 0, 2])
    };
    let mut scene: Scene = serde_json::from_value(json!({
        "schema_version":1,"id":"b7000000-0000-4000-8000-000000000000","label":"Behavior capability fixture","entities":{
            SWITCH:{"label":"Switch","components":{BEHAVIOR:{
                "initial":"idle","parameters":{"allowed":{"type":"bool","value":true},"delay":{"type":"integer","value":3}},
                "bindings":[{"name":"door_motion","entity_id":SEQUENCE_OWNER}],
                "states":[
                    {"name":"idle","transitions":[{"to":"opening","priority":10,"trigger":{"kind":"input","action":"activate"},"conditions":[{"capability":"bool.true","arguments":{"value":{"kind":"parameter","name":"allowed"}}}]}]},
                    {"name":"opening","enter":[{"capability":"sequence.play","target":"door_motion"},{"capability":"signal.broadcast","arguments":{"name":literal("text",json!("opened"))}}],"transitions":[{"to":"waiting","trigger":{"kind":"sequence_marker","source":"door_motion","name":"arrived"}}]},
                    {"name":"waiting","transitions":[{"to":"idle","trigger":{"kind":"after","ticks":{"kind":"parameter","name":"delay"}}}]}
                ]
            }}},
            DOOR:{"label":"Door","components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
            SEQUENCE_OWNER:{"label":"Door sequence","components":{SEQUENCE:{"duration_ticks":4,"autoplay":false,"tracks":[{"target":{"entity_id":DOOR,"property":"transform.translation"},"keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}},{"tick":4,"value":{"type":"vec3","value":destination}}]}],"cues":[{"tick":4,"action":{"kind":"marker","name":"arrived"}}]}}},
            OBSERVER:{"label":"Signal observer","components":{BEHAVIOR:{"initial":"idle","bindings":[{"name":"switch","entity_id":SWITCH}],"states":[{"name":"idle","transitions":[{"to":"received","trigger":{"kind":"signal","name":"opened","source":"switch"}}]},{"name":"received"}]}}}
        }
    })).unwrap();
    scene.entities.get_mut(DOOR).unwrap().components.extend(
        door.as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    scene
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    // Declaring actions after FeaturesPlugin is supported by the application API.
    builder.register_action("activate", "Activate the reusable mechanism", 0., 1.)?;
    Ok(builder)
}
pub fn input(pressed: bool) -> InputState {
    InputState {
        actions: [("activate".into(), if pressed { 1. } else { 0. })].into(),
        ..Default::default()
    }
}
