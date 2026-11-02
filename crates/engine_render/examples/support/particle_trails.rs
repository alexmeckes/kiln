//! Real fixed-tick particle histories, consumed by the existing native/browser fixture.
use serde_json::{Value, json};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
pub fn cases(mut base: Value, camera: &Value, texture: &str) -> Vec<Value> {
    for entity in base["entities"].as_object_mut().unwrap().values_mut() {
        entity["components"]["engine.presentation@1"] = json!({"role":"decoration","active":true});
    }
    let mut cases = Vec::new();
    for name in [
        "none", "curve", "textured", "straight", "detached", "cut", "expired", "break", "local",
        "world", "camera", "xy",
    ] {
        let mut scene = base.clone();
        let c = scene["entities"][OWNER]["components"]
            .as_object_mut()
            .unwrap();
        c.remove("engine.gpu_particle_state@1");
        c.remove("engine.gpu_particle_emitter@1");
        let mut source = json!({"capacity":2,"autoplay":true,"burst":2,"space":if name=="local" {"local"} else {"world"},"dimension":if name=="xy" {"xy"} else {"billboard"},"lifetime_ticks":[10,10],"position_min":[-0.4,-0.15,0],"position_max":[-0.4,0.15,0],"velocity_min":[4,3,0],"velocity_max":[4,3,0],"acceleration":if name=="straight" {json!([0,0,0])} else {json!([0,-50,0])},"size":[{"time":0,"value":0.02},{"time":1,"value":0.02}],"color":[{"time":0,"value":[1,0.3,0.1,1]},{"time":1,"value":[1,0.3,0.1,1]}]});
        if name != "none" {
            source["trail"] = json!({"capacity":4,"points_per_trail":16,"lifetime_ticks":12,"retain_after_death":name!="cut","break_distance":if name=="break" {0.001} else {10.},"width":[{"time":0,"value":0.12},{"time":1,"value":0.02}],"color":[{"time":0,"value":[1,0.6,0.05,1]},{"time":1,"value":[1,0.1,0,0]}]});
        }
        if name == "textured" {
            source["trail"]["texture"] = json!(texture);
        }
        if name == "local" || name == "world" {
            c["engine.transform3d@1"]["rotation"] =
                json!(glam::Quat::from_rotation_z(0.7).to_array());
            c["engine.transform3d@1"]["scale"] = json!([1.5, 0.7, 1.]);
        }
        c.insert("engine.particle_emitter@1".into(), source);
        let ticks = match name {
            "detached" | "cut" => 12,
            "expired" => 25,
            _ => 8,
        };
        let mut case = json!({"name":format!("tail_{name}"),"scene":scene,"time":0,"live_runtime":true,"advance_ticks":ticks,"visibility_probe":true});
        if name == "camera" {
            let mut view = camera.clone();
            view["projection"] = json!("perspective");
            view["yaw"] = json!(0.7);
            view["pitch"] = json!(0.3);
            case["camera"] = view;
        }
        cases.push(case);
    }
    cases
}
