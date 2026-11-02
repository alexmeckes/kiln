//! Engine-only fixture: coordinated properties and effects without game rules.
use engine_core::{Component, EngineBuilder, InputState};
use engine_features::{
    FeaturesPlugin,
    sequence_targets::{
        SequenceTargetAdapter, SequenceTargetDescriptor, SequenceTargetRegistry, SequenceValue,
        SequenceValueType,
    },
};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const OWNER: &str = "e2000000-0000-4000-8000-000000000001";
pub const OBJECT: &str = "e2000000-0000-4000-8000-000000000002";
pub const UI: &str = "e2000000-0000-4000-8000-000000000003";
pub const LIGHT: &str = "e2000000-0000-4000-8000-000000000004";
pub const CAMERA: &str = "e2000000-0000-4000-8000-000000000005";
pub const EFFECT: &str = "e2000000-0000-4000-8000-000000000006";
pub const MIXER: &str = "e2000000-0000-4000-8000-000000000007";
pub const INTENSITY: &str = "fixture.intensity@1";

/// The fixture extends the engine through the same typed plugin API available
/// to projects. The note demonstrates that sampling preserves unrelated data.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureIntensity {
    pub amount: f32,
    pub note: String,
}

fn validate_intensity(value: &FixtureIntensity) -> Result<(), String> {
    if !value.amount.is_finite() || !(0.0..=4.0).contains(&value.amount) || value.note.len() > 96 {
        return Err("Fixture intensity requires amount 0..4 and note of at most 96 bytes".into());
    }
    Ok(())
}

fn track(entity: &str, property: &str, kind: &str, from: Value, to: Value) -> Value {
    let easing = match property {
        "transform.translation" => json!({"back_out":{}}),
        "ui.background" => json!({"spring":{"oscillations":2,"damping":3}}),
        _ => json!("smooth_step"),
    };
    json!({"target":{"entity_id":entity,"property":property},"keys":[
        {"tick":0,"value":{"type":kind,"value":from},"easing":easing},
        {"tick":12,"value":{"type":kind,"value":to}}
    ]})
}

pub fn scene() -> Scene {
    let transform = json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]});
    serde_json::from_value(json!({
        "schema_version":1,"id":"e2000000-0000-4000-8000-000000000000",
        "label":"Reusable scene sequencing","entities":{
            OWNER:{"label":"Sequence","parent":null,"components":{
                "engine.sequence@1":{
                    "duration_ticks":12,"looped":true,
                    "sections":{"arrival":{"start_tick":0,"end_tick":6},"exit":{"start_tick":6,"end_tick":12}},
                    "tracks":[
                        track(OBJECT,"transform.translation","vec3",json!([-2,0,0]),json!([2,1,0])),
                        track(OBJECT,"transform.rotation","quaternion",json!([0,0,0,1]),json!([0,1,0,0])),
                        track(OBJECT,"material.color","vec3",json!([1,0.2,0.1]),json!([0.1,0.4,1])),
                        track(OBJECT,"fixture.intensity","scalar",json!(0.25),json!(3)),
                        track(UI,"ui.background","vec4",json!([0.1,0.2,0.3,1]),json!([0.4,0.1,0.2,0.5])),
                        track(UI,"ui.font_size","scalar",json!(16),json!(32)),
                        track(LIGHT,"light.intensity","scalar",json!(1),json!(8)),
                        track(CAMERA,"camera2d.height","scalar",json!(6),json!(10))
                    ],
                    "cues":[
                        {"tick":0,"action":{"kind":"marker","name":"entry"}},
                        {"tick":3,"action":{"kind":"audio","entity_id":MIXER,"cue":"ping"}},
                        {"tick":3,"action":{"kind":"particles","entity_id":EFFECT,"count":4}},
                        {"tick":3,"action":{"kind":"marker","name":"effects"}},
                        {"tick":12,"action":{"kind":"marker","name":"end"}}
                    ]
                }
            }},
            OBJECT:{"label":"Object","parent":null,"components":{
                "engine.transform3d@1":transform,
                "engine.shape@1":{"kind":"box","color":[1,1,1]},
                "engine.material@1":{"color":[1,1,1],"roughness":0.5,"metallic":0},
                INTENSITY:{"amount":0.25,"note":"Preserved independently of the animated amount"}
            }},
            UI:{"label":"UI","parent":null,"components":{"engine.ui@1":{"kind":"panel","text":"Sequence","background":[0.1,0.2,0.3,1]}}},
            LIGHT:{"label":"Light","parent":null,"components":{
                "engine.transform3d@1":transform,
                "engine.light@1":{"kind":"point","color":[1,1,1],"intensity":1,"range":10,"inner_cone":0,"outer_cone":0.5,"enabled":true}
            }},
            CAMERA:{"label":"2D Camera","parent":null,"components":{"engine.transform3d@1":transform,"engine.camera2d@1":{"height":6}}},
            EFFECT:{"label":"Particles","parent":null,"components":{
                "engine.transform3d@1":transform,"engine.particle_emitter@1":{"capacity":32,"autoplay":true,"lifetime_ticks":[20,20]}
            }},
            MIXER:{"label":"Audio mixer","parent":null,"components":{
                "engine.audio_mixer@1":{"buses":{"master":{}},"cues":{"ping":{"bus":"master","variants":[{"asset":"a".repeat(64),"duration_ticks":10}]}}}
            }}
        }
    })).expect("Static sequence fixture")
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<FixtureIntensity>(
        INTENSITY,
        json!({"fields":{
            "amount":{"type":"number","minimum":0,"maximum":4},
            "note":{"type":"string","max_length":96}
        }}),
        validate_intensity,
    )?;
    let mut targets = SequenceTargetRegistry::builtin();
    targets.register(SequenceTargetAdapter::component::<FixtureIntensity>(
        SequenceTargetDescriptor {
            property: "fixture.intensity".into(),
            component: INTENSITY.into(),
            write_paths: vec!["/amount".into()],
            value_types: vec![SequenceValueType::Scalar],
            parameter: false,
            bounds: Some([0., 4.]),
            description: "Fixture-owned scalar target; note remains unchanged".into(),
        },
        |component, _| Ok(SequenceValue::Scalar(component.amount)),
        |component, _, value| {
            let SequenceValue::Scalar(value) = value else {
                return Err("Fixture intensity requires a scalar".into());
            };
            component.amount = *value;
            Ok(())
        },
        validate_intensity,
        |_, _| Ok(()),
    ))?;
    targets.install(&mut builder)?;
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}

pub fn input() -> InputState {
    InputState::default()
}
