//! Shaped effects use the existing renderer proof and live native/Wasm runtime.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::FeaturesPlugin;
use engine_model::Scene;
use serde_json::{Value, json};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
pub fn cases(mut base: Value) -> Result<Vec<Value>, String> {
    // The bundled player assigns this role during startup. Pin it in every
    // fixture entity so the FeaturesPlugin-only native runtime has the same scene.
    for entity in base["entities"].as_object_mut().unwrap().values_mut() {
        entity["components"]["engine.presentation@1"] = json!({"role":"decoration","active":true});
    }
    let mut cases = Vec::new();
    for (name, shape, angle) in [
        (
            "disk",
            json!({"kind":"disk","inner_radius":0,"outer_radius":0.8}),
            0.6,
        ),
        (
            "ring",
            json!({"kind":"disk","inner_radius":0.8,"outer_radius":0.8}),
            0.6,
        ),
        (
            "sphere",
            json!({"kind":"sphere","inner_radius":0,"outer_radius":0.8}),
            0.6,
        ),
        (
            "shell",
            json!({"kind":"sphere","inner_radius":0.8,"outer_radius":0.8}),
            0.6,
        ),
        (
            "line",
            json!({"kind":"disk","inner_radius":0,"outer_radius":0}),
            0.,
        ),
        (
            "full_cone",
            json!({"kind":"sphere","inner_radius":0,"outer_radius":0}),
            std::f32::consts::PI,
        ),
    ] {
        let mut scene = base.clone();
        let c = scene["entities"][OWNER]["components"]
            .as_object_mut()
            .unwrap();
        c.remove("engine.gpu_particle_state@1");
        c.insert(
            "engine.presentation@1".into(),
            json!({"role":"decoration","active":true}),
        );
        let source = &mut c["engine.gpu_particle_emitter@1"];
        source["shape"] = shape;
        source["velocity_shape"] =
            json!({"kind":"cone","axis":[0,1,0],"half_angle_radians":angle,"speed":[0.4,1.2]});
        source["position_extent"] = json!([0, 0, 0]);
        source["velocity_min"] = json!([0, 0, 0]);
        source["velocity_max"] = json!([0, 0, 0]);
        source["acceleration"] = json!([0, 0, 0]);
        source["count"] = json!(512);
        source["emission"] = json!({"space":"local","burst":512,"autoplay":true});
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin)?;
        let mut run = builder.build(serde_json::from_value::<Scene>(scene).unwrap(), 17)?;
        run.advance(25, InputState::default())?;
        cases.push(json!({"name":format!("shape_{name}"),"scene":run.checkpoint()?.scene,"time":0,"requires_compute":true,"expected_workgroups":8,"visibility_probe":true}));
    }
    // Identical saved births; only local space follows the edited owner frame.
    for space in ["local", "world"] {
        let mut scene = cases[0]["scene"].clone();
        let c = scene["entities"][OWNER]["components"]
            .as_object_mut()
            .unwrap();
        c.remove("engine.gpu_particle_state@1");
        c["engine.gpu_particle_emitter@1"]["emission"]["space"] = json!(space);
        c["engine.transform3d@1"]["rotation"] = json!(glam::Quat::from_rotation_x(0.7).to_array());
        c["engine.transform3d@1"]["scale"] = json!([1.2, 0.8, 1.5]);
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin)?;
        let mut run = builder.build(serde_json::from_value(scene).unwrap(), 17)?;
        run.advance(25, InputState::default())?;
        cases.push(json!({"name":format!("shape_{space}_before"),"scene":run.checkpoint()?.scene,"time":0,"requires_compute":true,"expected_workgroups":8,"visibility_probe":true}));
        run = run.edited_candidate(|w| {
            let mut pose = w.get::<Transform>(OWNER).unwrap().clone();
            pose.translation = [1.2, 0., 0.];
            pose.rotation = glam::Quat::from_rotation_z(0.8).to_array();
            w.insert(OWNER, pose)
        })?;
        cases.push(json!({"name":format!("shape_{space}_moved"),"scene":run.checkpoint()?.scene,"time":0,"requires_compute":true,"expected_workgroups":8,"visibility_probe":true}));
    }
    Ok(cases)
}
