use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_features::*;
use serde_json::{Value, json};
#[allow(dead_code)]
#[path = "behavior_tree.rs"]
mod base;
pub use base::{OWNER, input, scene};
pub fn condition(name: &str) -> Value {
    json!({"capability":"bool.true","arguments":{"value":{"kind":"parameter","name":name}}})
}
pub fn signal(name: &str) -> Value {
    json!({"capability":"signal.broadcast","arguments":{"name":{"kind":"literal","value":{"type":"text","value":name}}}})
}
pub fn task(name: &str, done: &str) -> Value {
    json!({"kind":"task","timeout_ticks":12,"start":[signal(&format!("{name}_start"))],"cancel":[signal(&format!("{name}_cancel"))],"success":condition(done)})
}
pub fn reactive() -> Value {
    json!({"root":"root","parameters":{"high":{"type":"bool","value":false},"done":{"type":"bool","value":false}},"nodes":{
        "root":{"kind":"reactive_selector","branches":[{"conditions":[condition("high")],"child":"high"},{"conditions":[],"child":"low"}]},
        "high":task("high","done"),"low":task("low","done")
    }})
}
pub fn guarded() -> Value {
    let mut source = reactive();
    source["parameters"]["high"]["value"] = json!(true);
    source["nodes"]["root"] =
        json!({"kind":"reactive_sequence","conditions":[condition("high")],"child":"high"});
    source["nodes"].as_object_mut().unwrap().remove("low");
    source
}
pub fn parallel(policy: &str) -> Value {
    json!({"root":"root","parameters":{"a":{"type":"bool","value":false},"b":{"type":"bool","value":false},"done":{"type":"bool","value":false}},"nodes":{
        "root":{"kind":"parallel","children":["a","b"],"success":policy},"a":task("a","a"),"b":task("b","b")
    }})
}
pub fn builder() -> EngineBuilder {
    let mut b = base::builder();
    for action in ["high", "low", "a", "b"] {
        b.register_action(action, action, 0., 1.).unwrap();
    }
    b.add_system(
        SystemDescriptor::new("reactive.controls").before("features.behavior"),
        |w, c| {
            for (action, parameter, value) in [
                ("high", "high", true),
                ("low", "high", false),
                ("a", "a", true),
                ("b", "b", true),
            ] {
                if c.input.action(action) > 0. {
                    set_behavior_tree_parameter(w, OWNER, parameter, BehaviorValue::Bool(value))?;
                }
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
pub fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for kind in ["reactive", "guarded", "all", "any", "timeout"] {
        let source = if kind == "reactive" {
            reactive()
        } else if kind == "guarded" {
            guarded()
        } else {
            parallel(if kind == "any" { "any" } else { "all" })
        };
        let mut e = builder().build(scene(source), 17)?;
        e.step(InputState::default())?;
        let checkpoint = e.checkpoint()?;
        let mut r = e.restored_candidate(
            serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        )?;
        let mut frames = Vec::new();
        for tick in 0..18 {
            let action = match (kind, tick) {
                ("reactive", 0) => "high",
                ("reactive", 3) | ("guarded", 3) => "low",
                ("reactive", 6) => "done",
                (_, 1) => "pause",
                (_, 2) => "resume",
                ("all" | "any", 4) => "a",
                ("all" | "any", 7) => "b",
                _ => "",
            };
            let i = if action.is_empty() {
                InputState::default()
            } else {
                input(action)
            };
            e.step(i.clone())?;
            r.step(i)?;
            if e.checkpoint()? != r.checkpoint()? {
                return Err("Reactive continuation differs".into());
            }
            frames.push(e.snapshot()?);
        }
        let dormant = e.dormant_candidate(e.world().tick() + 30)?;
        if dormant.checkpoint()?
            != dormant
                .restored_candidate(dormant.checkpoint()?)?
                .checkpoint()?
        {
            return Err("Reactive dormant continuation differs".into());
        }
        cases.push(json!({"kind":kind,"initial":checkpoint,"frames":frames,"final":e.checkpoint()?,"dormant":dormant.checkpoint()?}));
    }
    Ok(json!({"cases":cases}))
}
