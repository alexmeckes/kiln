//! Existing emitter fixtures exercise the shared surface contract without game rules.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
const MOTION: &str = "e5000000-0000-4000-8000-000000000003";

pub fn program(texture: &str) -> Value {
    let source = json!({"format":"engine-material-program","version":1,
        "textures":{"noise":{"asset":texture,"role":"data"}},
        "parameters":{"tint":{"type":"vec3","default":[0.1,0.2,1]},"opacity":{"type":"float","default":0.8},"cut":{"type":"float","default":0},"clock":{"type":"float","default":0},"glow":{"type":"float","default":0}},
        "source":"fn material_effect(input: MaterialInput) -> MaterialOutput { var output = material_default(input); let noise = sample_noise(input.uv).r; let pulse = mix(1., 0.5 + 0.5 * cos(input.time_seconds * 6.), param_clock()); output.base_color = vec4<f32>(param_tint() * (0.5 + 0.5 * noise) * pulse, param_opacity() * step(param_cut(), input.uv.x)); output.emission = param_tint() * param_glow(); return output; }"
    }).to_string();
    json!({"source":source,"id":format!("{:x}",Sha256::digest(source.as_bytes()))})
}
pub fn cases(base: Value, camera: &Value, program: &str) -> Vec<Value> {
    let soft = super::soft_trails::cases(base, camera);
    let mut result = Vec::new();
    for kind in ["quad", "standalone", "attached"] {
        let source_name = if kind == "standalone" {
            "softtrail_standalone_hard"
        } else {
            "softtrail_particle_hard"
        };
        for mode in [
            "default",
            "tinted",
            "cut",
            "resurrect",
            "soft_hard",
            "soft_soft",
            "weighted",
            "additive",
            "xy",
            "animated",
            "clockoff",
            "clockon",
        ] {
            let mut case = soft
                .iter()
                .find(|v| v["name"] == source_name)
                .unwrap()
                .clone();
            case["name"] = json!(format!("effectmat_{kind}_{mode}"));
            let c = &mut case["scene"]["entities"][OWNER]["components"];
            let emitter = if kind == "standalone" {
                "engine.trail_emitter@1"
            } else {
                "engine.particle_emitter@1"
            };
            if kind == "quad" {
                c[emitter]["trail"] = Value::Null;
                c[emitter]["size"] = json!([{"time":0,"value":0.6},{"time":1,"value":0.6}]);
                for field in [
                    "position_min",
                    "position_max",
                    "velocity_min",
                    "velocity_max",
                ] {
                    c[emitter][field] = json!([0, 0, 0]);
                }
            }
            if mode != "default" {
                c["engine.surface@1"] = json!({"program":program,"parameters":{"tint":[0.1,0.2,1],"opacity":0.8,"cut":0,"clock":0,"glow":0}});
            }
            if mode == "cut" {
                c["engine.surface@1"]["parameters"]["cut"] = json!(0.95);
            }
            if mode == "clockon" {
                c["engine.surface@1"]["parameters"]["clock"] = json!(1);
            }
            if mode == "resurrect" {
                let style = if kind == "attached" {
                    &mut c[emitter]["trail"]
                } else {
                    &mut c[emitter]
                };
                style["color"] = json!([{"time":0,"value":[0,0,0,0]},{"time":1,"value":[0,0,0,0]}]);
            }
            if mode == "soft_soft" {
                let style = if kind == "attached" {
                    &mut c[emitter]["trail"]
                } else {
                    &mut c[emitter]
                };
                style["soft_distance"] = json!(0.8);
            }
            if mode == "weighted" {
                c["engine.render_pipeline@1"]["transparency"] = json!("weighted");
            }
            if mode == "additive" {
                c[emitter]["blend"] = json!("additive");
            }
            if mode == "xy" {
                c[emitter]["dimension"] = json!("xy");
            }
            if mode == "animated" {
                case["scene"]["entities"][MOTION]["components"]["engine.sequence@1"]["tracks"].as_array_mut().unwrap().push(json!({
                    "target":{"entity_id":OWNER,"property":"surface.parameter","parameter":"tint"},
                    "keys":[{"tick":0,"value":{"type":"vec3","value":[0.1,0.2,1]}},{"tick":40,"value":{"type":"vec3","value":[1,0.2,0.1]}}]
                }));
            }
            result.push(case);
        }
    }
    result
}
