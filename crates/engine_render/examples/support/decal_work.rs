//! Existing renderer fixture: bounded decals over a mostly offscreen receiver set.
use serde_json::{Value, json};
use std::collections::BTreeMap;
fn id(n: usize) -> String {
    format!("e7700000-0000-4000-8000-{n:012}")
}
pub fn cases(texture: &str) -> Vec<Value> {
    let mut cases = Vec::new();
    for mode in ["clipped", "shifted", "rotated", "hidden"] {
        let mut entities = BTreeMap::new();
        for i in 0usize..512 {
            let slot = i.saturating_sub(448);
            let x = if i < 448 {
                100. + i as f32
            } else {
                (slot % 8) as f32 * 0.4 - 1.4
            };
            let y = (slot / 8) as f32 * 0.4 - 1.4;
            entities.insert(id(1000+i), json!({"label":"Receiver","parent":null,"components":{
                "engine.transform3d@1":{"translation":[x,y,0],"rotation":[0,0,0,1],"scale":[0.3,0.3,0.3]},
                "engine.shape@1":{"kind":"box","color":[0.2,0.4,0.6]},
                "engine.presentation@1":{"active":true,"role":"decoration"},
                "engine.material@1":{"color":[0.2,0.4,0.6],"roughness":0.8,"metallic":0,"shading":"unlit"}
            }}));
        }
        for i in 0..64 {
            let x = (i % 8) as f32 * 0.4 - 1.4 + if mode == "shifted" { 0.08 } else { 0. };
            let y = (i / 8) as f32 * 0.4 - 1.4;
            let rotation =
                glam::Quat::from_rotation_z(if mode == "rotated" { 0.6 } else { 0. }).to_array();
            let mut components = json!({
                "engine.transform3d@1":{"translation":[x,y,0.15],"rotation":rotation,"scale":[1,1,1]},
                "engine.presentation@1":{"active":mode!="hidden","role":"decoration"},
                "engine.decal@1":{"receiver":id(1448+i),"texture":texture,"size":[0.22,0.18,0.1],"color":[1,1,1,0.9],"normal_cos":0.2,"offset":0.002}
            });
            if i == 0 {
                components["engine.render_pipeline@1"] =
                    json!({"hdr":"off","environment":{"shadows":false}});
            }
            entities.insert(
                id(i + 1),
                json!({"label":"Projector","parent":null,"components":components}),
            );
        }
        cases.push(json!({"name":format!("decal_work_{mode}"),"live_runtime":true,"time":0,"camera":{"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":5,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100},"scene":{"schema_version":1,"id":id(0),"label":"Decal work","entities":entities}}));
    }
    cases
}
