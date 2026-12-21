#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_features::*;
use serde_json::{Value, json};
pub const OWNER: &str = "b8000000-0000-4000-8000-000000000001";
pub const FSM: &str = "b8000000-0000-4000-8000-000000000002";
pub fn tree() -> Value {
    json!({"root":"root","parameters":{"done":{"type":"bool","value":false}},"nodes":{
    "root":{"kind":"sequence","children":["wait","task","repeat"]},
    "wait":{"kind":"wait","trigger":{"kind":"input","action":"go"}},
    "task":{"kind":"task","start":[{"capability":"signal.broadcast","arguments":{"name":{"kind":"literal","value":{"type":"text","value":"started"}}}}],"success":{"capability":"bool.true","arguments":{"value":{"kind":"parameter","name":"done"}}},"cancel":[{"capability":"signal.broadcast","arguments":{"name":{"kind":"literal","value":{"type":"text","value":"cancelled"}}}}],"timeout_ticks":20},
    "repeat":{"kind":"repeat","child":"delay","count":3},
    "delay":{"kind":"wait","trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":2}}}}
    }})
}
pub fn scene(candidate: Value) -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"b8000000-0000-4000-8000-000000000000","label":"Tree fixture","entities":{OWNER:{"label":"Tree","components":{BEHAVIOR_TREE:candidate}},FSM:{"label":"Observer","components":{BEHAVIOR:{"initial":"idle","states":[{"name":"idle","transitions":[{"to":"started","trigger":{"kind":"signal","name":"started"}}]},{"name":"started","transitions":[{"to":"cancelled","trigger":{"kind":"signal","name":"cancelled"}}]},{"name":"cancelled"}]}}}}})).unwrap()
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    for a in ["go", "done", "cancel", "pause", "resume", "restart"] {
        b.register_action(a, a, 0., 1.).unwrap();
    }
    b.add_system(
        SystemDescriptor::new("tree.controls").before("features.behavior"),
        |w, c| {
            if c.input.action("done") > 0. {
                set_behavior_tree_parameter(w, OWNER, "done", BehaviorValue::Bool(true))?;
            }
            if c.input.action("cancel") > 0. {
                stop_behavior_tree(w, OWNER, c)?;
            }
            if c.input.action("pause") > 0. {
                pause_behavior_tree(w, OWNER, true)?;
            }
            if c.input.action("resume") > 0. {
                pause_behavior_tree(w, OWNER, false)?;
            }
            if c.input.action("restart") > 0. {
                restart_behavior_tree(w, OWNER)?;
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
pub fn input(a: &str) -> InputState {
    InputState {
        actions: [(a.into(), 1.)].into(),
        ..Default::default()
    }
}
