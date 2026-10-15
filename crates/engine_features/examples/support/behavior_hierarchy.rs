use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use serde_json::json;
pub const OWNER: &str = "b7000000-0000-4000-8000-000000000011";
pub fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"b7000000-0000-4000-8000-000000000010","label":"Hierarchy fixture","entities":{OWNER:{"label":"Actor","components":{BEHAVIOR:{"initial":"alive","states":[
{"name":"alive","initial":"patrol","transitions":[{"to":"dead","priority":20,"trigger":{"kind":"input","action":"die"}},{"to":"rest","trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":4}}}}]},
{"name":"patrol","parent":"alive","transitions":[{"to":"chase","trigger":{"kind":"input","action":"chase"}}]},
{"name":"chase","parent":"alive","transitions":[{"to":"patrol","trigger":{"kind":"input","action":"patrol"}}]},
{"name":"rest","transitions":[{"to":"alive","trigger":{"kind":"input","action":"restart"}}]},
{"name":"dead"}]}}}}})).unwrap()
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    for a in ["die", "chase", "patrol", "restart"] {
        b.register_action(a, a, 0., 1.).unwrap();
    }
    b
}
pub fn input(a: &str) -> InputState {
    InputState {
        actions: [(a.into(), 1.)].into(),
        ..Default::default()
    }
}
