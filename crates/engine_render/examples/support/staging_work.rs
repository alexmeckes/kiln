//! Bounded upload populations in the existing native/browser fixture.
use serde_json::{Value, json};
use std::collections::BTreeMap;
fn id(n: usize) -> String {
    format!("e7900000-0000-4000-8000-{n:012}")
}
fn entity(position: [f32; 3], extra: Value) -> Value {
    let mut components = json!({"engine.transform3d@1":{"translation":position,"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.presentation@1":{"active":true,"role":"decoration"}});
    components
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    json!({"label":"Upload source","parent":null,"components":components})
}
pub fn cases(texture: &str) -> Vec<Value> {
    let mut result = Vec::new();
    let camera = json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":5,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100});
    for mode in ["mixed", "multiview", "small", "empty"] {
        let mut entities = BTreeMap::new();
        let count = |full| {
            if mode == "empty" {
                0
            } else if mode == "small" {
                1
            } else {
                full
            }
        };
        for i in 0..count(256) {
            let mut e = entity(
                [
                    (i % 16) as f32 * 0.15 - 1.1,
                    (i / 16) as f32 * 0.15 - 1.1,
                    0.,
                ],
                json!({"engine.shape@1":{"kind":"box","color":[0.2,0.6,0.8]}}),
            );
            e["components"]["engine.transform3d@1"]["scale"] = json!([0.08, 0.08, 0.08]);
            entities.insert(id(i + 1), e);
        }
        for i in 0..count(128) {
            entities.insert(
                id(i + 1001),
                entity(
                    [
                        (i % 16) as f32 * 0.16 - 1.2,
                        (i / 16) as f32 * 0.16 - 0.5,
                        0.3,
                    ],
                    json!({"engine.sprite@1":{"texture":texture,"size":[0.09,0.09]}}),
                ),
            );
        }
        for i in 0..count(32) {
            let burst = if mode == "small" { 2 } else { 32 };
            entities.insert(id(i+2001),entity([(i%8) as f32*0.25-0.9,(i/8) as f32*0.3-0.5,0.6],json!({"engine.particle_emitter@1":{"capacity":burst,"burst":burst,"autoplay":true,"lifetime_ticks":[120,120],"position_min":[-0.05,-0.05,0],"position_max":[0.05,0.05,0],"velocity_min":[0,0,0],"velocity_max":[0,0,0],"size":[{"time":0,"value":0.035},{"time":1,"value":0.035}]}})));
        }
        let views:Vec<_>=(0..if mode=="multiview" {2} else {0}).map(|i|json!({"id":format!("view{i}"),"size":[64,64],"camera":camera,"rect":[i as f32*0.2,0,0.2,0.2]})).collect();
        entities.insert(id(5000),entity([0.;3],json!({"engine.render_pipeline@1":{"hdr":"off","environment":{"shadows":false},"views":views}})));
        result.push(json!({"name":format!("staging_{mode}"),"live_runtime":true,"advance_ticks":1,"time":0,"camera":camera,"scene":{"schema_version":1,"id":id(0),"label":"Staging work","entities":entities}}));
    }
    // Overlapping alpha layers, XY particles and equal-depth billboards expose
    // ordering mistakes that sparse upload populations would hide.
    for (source, name) in [(0, "staging_sorting"), (1, "staging_sorting_multiview")] {
        let mut case = result[source].clone();
        case["name"] = json!(name);
        for (i, (_, e)) in case["scene"]["entities"]
            .as_object_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            let c = &mut e["components"];
            if c.get("engine.sprite@1").is_some() {
                c["engine.transform3d@1"]["translation"] = json!([0, 0, 0.3]);
                c["engine.sprite@1"]["size"] = json!([0.7, 0.7]);
                c["engine.sprite@1"]["layer"] = json!((i % 7) as i32 - 3);
                c["engine.sprite@1"]["tint"] = json!([i as f32 / 512., 0.3, 0.8, 0.15]);
            }
            if c.get("engine.particle_emitter@1").is_some() {
                let xy = i % 2 == 0;
                c["engine.transform3d@1"]["translation"] =
                    json!([0, 0, if xy { 0.3 } else { 0.6 }]);
                let emitter = &mut c["engine.particle_emitter@1"];
                emitter["dimension"] = json!(if xy { "xy" } else { "billboard" });
                emitter["position_min"] = json!([-0.2, -0.2, 0]);
                emitter["position_max"] = json!([0.2, 0.2, 0]);
                emitter["color"] = json!([{"time":0,"value":[0.2,0.8,0.4,0.25]},{"time":1,"value":[0.2,0.8,0.4,0.25]}]);
            }
        }
        result.push(case);
    }
    result
}
