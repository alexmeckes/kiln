//! Authored moving ribbons and an independently moving opaque intersection plane.
use serde_json::{Value, json};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
const WALL: &str = "e5000000-0000-4000-8000-000000000002";
const MOTION: &str = "e5000000-0000-4000-8000-000000000003";
fn track(entity: &str, keys: &[(u32, [f32; 3])]) -> Value {
    json!({"target":{"entity_id":entity,"property":"transform.translation"},"keys":keys.iter().map(|(tick,p)|json!({"tick":tick,"value":{"type":"vec3","value":p}})).collect::<Vec<_>>()})
}
pub fn cases(mut base: Value, camera: &Value) -> Vec<Value> {
    for entity in base["entities"].as_object_mut().unwrap().values_mut() {
        entity["components"]["engine.presentation@1"] = json!({"role":"decoration","active":true});
    }
    let mut cases = Vec::new();
    for kind in ["standalone", "particle"] {
        for name in [
            "hard",
            "soft",
            "far",
            "empty_hard",
            "empty_soft",
            "perspective_hard",
            "perspective_soft",
            "weighted_hard",
            "weighted_soft",
            "additive_hard",
            "additive_soft",
            "secondary_hard",
            "secondary_soft",
            "padded_hard",
            "padded_soft",
        ] {
            let mut scene = base.clone();
            let soft = if name == "soft" || name == "far" || name.ends_with("_soft") {
                0.8
            } else {
                0.
            };
            let mut style = json!({"soft_distance":soft,"lifetime_ticks":120,"width":[{"time":0,"value":0.6},{"time":1,"value":0.6}],"color":[{"time":0,"value":[1,0.1,0.05,0.8]},{"time":1,"value":[1,0.1,0.05,0.8]}]});
            let c = scene["entities"][OWNER]["components"]
                .as_object_mut()
                .unwrap();
            c.remove("engine.gpu_particle_emitter@1");
            c.remove("engine.gpu_particle_state@1");
            let mut tracks = Vec::new();
            let blend = if name.starts_with("additive") {
                "additive"
            } else {
                "alpha"
            };
            if kind == "standalone" {
                style["autoplay"] = json!(true);
                style["capacity"] = json!(64);
                style["min_distance"] = json!(0);
                style["blend"] = json!(blend);
                c.insert("engine.trail_emitter@1".into(), style);
                tracks.push(track(OWNER, &[(0, [-1., 0., 0.]), (40, [3., 0., 0.])]));
            } else {
                style["capacity"] = json!(1);
                style["points_per_trail"] = json!(64);
                c.insert("engine.particle_emitter@1".into(),json!({"autoplay":true,"capacity":1,"burst":1,"lifetime_ticks":[120,120],"position_min":[-1,0,0],"position_max":[-1,0,0],"velocity_min":[6,0,0],"velocity_max":[6,0,0],"acceleration":[0,0,0],"size":[{"time":0,"value":0},{"time":1,"value":0}],"trail":style,"blend":blend}));
            }
            let pipeline = &mut c["engine.render_pipeline@1"];
            if name.starts_with("weighted") || name.starts_with("additive") {
                pipeline["transparency"] = json!("weighted");
            }
            if name.starts_with("padded") {
                pipeline["resolution"] = json!({"size":[160,120],"filter":"nearest","overscan":2,"snap_camera":true,"subpixel_compensation":true});
            }
            if name.starts_with("secondary") {
                pipeline["views"] = json!([{"id":"ribbon","size":[128,128],"camera":{"projection":"perspective","target":[0,0,0],"yaw":0,"pitch":0,"distance":4,"near":0.05,"far":100},"rect":[0,0,1,1],"opacity":1}]);
            }
            if name.starts_with("empty") {
                scene["entities"].as_object_mut().unwrap().remove(WALL);
            } else {
                let z = if name == "far" { -2. } else { -0.75 };
                let wall = &mut scene["entities"][WALL]["components"];
                wall["engine.transform3d@1"]["translation"] = json!([0, 0, z]);
                wall["engine.transform3d@1"]["scale"] = json!([3, 3, 1]);
                wall["engine.material@1"] =
                    json!({"shading":"unlit","color":[0.02,0.02,0.02],"roughness":1,"metallic":0});
                tracks.push(track(
                    WALL,
                    &[(0, [0., 0., z]), (16, [0., 0., z]), (28, [0., 0., -1.5])],
                ));
            }
            scene["entities"][MOTION] = json!({"label":"Motion stimulus","parent":null,"components":{"engine.presentation@1":{"role":"decoration","active":true},"engine.sequence@1":{"duration_ticks":40,"autoplay":true,"tracks":tracks}}});
            // A particle case without a wall has no sequence tracks to execute.
            if scene["entities"][MOTION]["components"]["engine.sequence@1"]["tracks"]
                .as_array()
                .unwrap()
                .is_empty()
            {
                scene["entities"].as_object_mut().unwrap().remove(MOTION);
            }
            let mut case = json!({"name":format!("softtrail_{kind}_{name}"),"scene":scene,"time":0,"live_runtime":true,"advance_ticks":16,"visibility_probe":true});
            if name.starts_with("perspective") || name.starts_with("secondary") {
                let mut view = camera.clone();
                view["projection"] = json!("perspective");
                if name.starts_with("secondary") {
                    view["target"] = json!([1000, 0, 0]);
                }
                case["camera"] = view;
            }
            cases.push(case);
        }
    }
    cases
}
