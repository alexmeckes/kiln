//! Ordinary authored sequences drive a live trail; browser tests reuse this scene
//! rather than reproducing motion, aging, curves or history sampling in JavaScript.
use engine_core::{EngineBuilder, InputState};
use engine_features::{FeaturesPlugin, extract_trails};
use engine_model::Scene;
use serde_json::{Value, json};

pub const EMITTER: &str = "c8700000-0000-4000-8000-000000000001";
pub const SEQUENCE: &str = "c8700000-0000-4000-8000-000000000002";

pub fn fixture() -> Result<Value, String> {
    let keys = [
        (0, [-4., 0., 0.]),
        (20, [-2., 0., 0.]),
        (40, [0., 2., 0.]),
        (41, [1., -2., 0.]),
        (60, [3., 0., 0.]),
        (80, [4., 0., 0.]),
    ];
    let scene: Scene = serde_json::from_value(json!({
        "schema_version":1, "id":"c8700000-0000-4000-8000-000000000000",
        "label":"Live ribbon browser fixture", "entities":{
            EMITTER:{"label":"Sequence-driven ribbon", "parent":null,"components":{
                "engine.transform3d@1":{"translation":[-4,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.trail_emitter@1":{
                    "autoplay":true,"capacity":128,"dimension":"xy","lifetime_ticks":120,
                    "min_distance":0,"break_distance":1.5,
                    "width":[{"time":0,"value":0.8},{"time":1,"value":0.1}],
                    "color":[{"time":0,"value":[0.05,0.1,1,1]},{"time":1,"value":[1,0.05,0.05,1]}]
                }
            }},
            SEQUENCE:{"label":"Authored motion", "parent":null,"components":{
                "engine.sequence@1":{"duration_ticks":80,"autoplay":true,"tracks":[{
                    "target":{"entity_id":EMITTER,"property":"transform.translation"},
                    "keys":keys.into_iter().map(|(tick,point)|json!({"tick":tick,"value":{"type":"vec3","value":point}})).collect::<Vec<_>>()
                }]}
            }}
        }
    })).map_err(|error| error.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    let mut run = builder.build(scene.clone(), 17)?;
    let mut cases = Vec::new();
    let mut elapsed = 0;
    for ticks in [20, 40, 60, 80] {
        run.advance(ticks - elapsed, InputState::default())?;
        elapsed = ticks;
        cases.push(json!({"ticks":ticks,"strips":extract_trails(run.world())?}));
    }
    Ok(json!({"scene":scene,"emitter":EMITTER,"cases":cases,"save_tick":40,"end_tick":80}))
}
