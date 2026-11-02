//! Shared authored inputs for CPU/WebGL and compute/native/WebGPU quad geometry.
use serde_json::{Value, json};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
pub fn cases(mut base: Value, camera: &Value) -> Vec<Value> {
    for entity in base["entities"].as_object_mut().unwrap().values_mut() {
        entity["components"]["engine.presentation@1"] = json!({"role":"decoration","active":true});
    }
    let mut cases = Vec::new();
    for kind in ["cpu", "gpu"] {
        for name in [
            "plain",
            "aspect",
            "aligned",
            "stationary",
            "stationary_fixed",
            "parallel",
            "parallel_fixed",
            "capped",
            "camera",
            "local_frame",
            "world_frame",
        ] {
            let velocity = match name {
                "stationary" | "stationary_fixed" => [0., 0., 0.],
                "parallel" | "parallel_fixed" => [0., 0., 2.],
                "capped" => [20., 10., 0.],
                _ => [1., 0.5, 0.],
            };
            let mut scene = base.clone();
            let c = scene["entities"][OWNER]["components"]
                .as_object_mut()
                .unwrap();
            c.remove("engine.gpu_particle_state@1");
            c.remove("engine.gpu_particle_emitter@1");
            let space = if name == "local_frame" {
                "local"
            } else {
                "world"
            };
            let mut source = if kind == "gpu" {
                json!({"count":1,"seed":73,"lifetime_ticks":120,"velocity_min":velocity,"velocity_max":velocity,"acceleration":[0,0,0],"size":0.3,"color":[1,0.5,0.1,1],"emission":{"space":space,"burst":1,"autoplay":true}})
            } else {
                json!({"capacity":1,"seed":73,"autoplay":true,"space":space,"burst":1,"lifetime_ticks":[120,120],"velocity_min":velocity,"velocity_max":velocity,"acceleration":[0,0,0],"size":[{"time":0,"value":0.3},{"time":1,"value":0.3}],"color":[{"time":0,"value":[1,0.5,0.1,1]},{"time":1,"value":[1,0.5,0.1,1]}]})
            };
            if name != "plain" {
                source["billboard"] = json!({"aspect_ratio":0.25,"velocity_aligned":!matches!(name,"aspect"|"stationary_fixed"|"parallel_fixed"),"stretch_seconds":if name=="aspect" {0.} else {0.5},"max_length":1.});
            }
            if name.ends_with("_frame") {
                c["engine.transform3d@1"]["rotation"] =
                    json!(glam::Quat::from_rotation_z(0.7).to_array());
                c["engine.transform3d@1"]["scale"] = json!([2., 0.5, 1.]);
            }
            c.insert(
                if kind == "gpu" {
                    "engine.gpu_particle_emitter@1"
                } else {
                    "engine.particle_emitter@1"
                }
                .into(),
                source,
            );
            let mut case = json!({"name":format!("alignment_{kind}_{name}"),"scene":scene,"time":0,"requires_compute":kind=="gpu","live_runtime":true,"advance_ticks":1,"visibility_probe":true});
            if name == "camera" {
                let mut changed = camera.clone();
                changed["projection"] = json!("perspective");
                changed["yaw"] = json!(0.6);
                changed["pitch"] = json!(0.4);
                case["camera"] = changed;
            }
            cases.push(case);
        }
    }
    cases
}
