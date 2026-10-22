//! Engine-only native/Wasm fixture; no authored game or engine-specific game rules.
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const MOVING: &str = "cb000000-0000-4000-8000-000000000001";
pub const BODY: &str = "cb000000-0000-4000-8000-000000000002";
pub const BUTTON: &str = "cb000000-0000-4000-8000-000000000003";
pub const LABEL: &str = "cb000000-0000-4000-8000-000000000004";
pub const AUDIO: &str = "cb000000-0000-4000-8000-000000000005";
pub const OBSERVATIONS: &str = "fixture.native_observations@1";
// A standard named type keeps the registered Rust identity identical when this
// fixture is included by the desktop executable and the Wasm replay example.
pub type Observations = BTreeMap<String, u64>;
pub fn application() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause")?;
    b.register_action("move", "Native fixture movement", -1., 1.)?;
    b.register_action("confirm", "Native fixture button", 0., 1.)?;
    b.register_action("pad_fire", "Controller fixture button", 0., 1.)?;
    b.register_action(
        "pointer_x",
        "2D pointer must be absent for the fixture's 3D camera",
        -1.,
        1.,
    )?;
    b.register_action("wheel", "Logical downward wheel pixels", -1., 1.)?;
    b.register_action("look_x", "Captured relative horizontal motion", -1., 1.)?;
    b.register_action("aim_x", "World-plane cursor X", -1., 1.)?;
    b.register_action("aim_z", "World-plane cursor Z", -1., 1.)?;
    b.add_plugin(engine_core::input_contexts::InputContextsPlugin {
        default_context: "game".into(),
        contexts: vec![engine_core::input_contexts::InputContext {
            name: "game".into(),
            actions: [
                "move",
                "confirm",
                "pad_fire",
                "pointer_x",
                "aim_x",
                "aim_z",
                "wheel",
                "look_x",
            ]
            .map(str::to_owned)
            .into(),
            modal: false,
            buffer_samples: 6,
        }],
    })?;
    b.add_plugin(engine_features::FeaturesPlugin)?;
    b.add_plugin(engine_physics::PhysicsPlugin)?;
    b.register_resource(
        OBSERVATIONS,
        Observations::from([("steps".into(), 0), ("confirmations".into(), 0)]),
        |v| {
            if v.len() == 2
                && v.get("steps").is_some_and(|steps| {
                    *steps <= engine_core::MAX_TICK
                        && v.get("confirmations").is_some_and(|count| count <= steps)
                })
            {
                Ok(())
            } else {
                Err("Invalid fixture observations".into())
            }
        },
    )?;
    b.add_system(
        SystemDescriptor::new("fixture.input")
            .before("physics.step")
            .before("features.ui"),
        |w, c| {
            let pressed = w.action_state("game", "confirm").unwrap().just_pressed;
            w.get_mut::<Transform>(MOVING)
                .ok_or("Missing moving shape")?
                .translation[0] += c.input.action("move") * c.dt;
            let stats = w.resource_mut::<Observations>().unwrap();
            *stats.get_mut("steps").unwrap() += 1;
            *stats.get_mut("confirmations").unwrap() += u64::from(pressed);
            w.cancel_buffered_presses("game", "move")?;
            w.cancel_buffered_presses("game", "confirm")?;
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn scene(audio: &str) -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"cb000000-0000-4000-8000-000000000000","label":"Native player fixture","entities":{
 MOVING:{"label":"Mapped-input cube","parent":null,"components":{
 "engine.transform3d@1":{"translation":[-1,1,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.shape@1":{"kind":"box","color":[0.1,0.7,0.9]},
 "engine.input_map@1":{"pointer_lock":true,"bindings":[{"kind":"gamepad_player_button","player":0,"button":2,"action":"pad_fire"},{"kind":"gamepad_player_axis","player":0,"axis":0,"action":"move","deadzone":0.2,"scale":1},{"kind":"mouse_axis","axis":"x","action":"look_x","sensitivity":0.01},{"kind":"mouse_axis","axis":"wheel","action":"wheel","sensitivity":0.01},{"kind":"keyboard","code":"KeyD","action":"move","value":1},{"kind":"keyboard","code":"KeyA","action":"move","value":-1},{"kind":"keyboard","code":"KeyP","action":"pause","value":1},{"kind":"keyboard","code":"Enter","action":"confirm","value":1},{"kind":"pointer_axis","axis":"x","action":"pointer_x","min":-10,"max":10},{"kind":"pointer_plane_axis","normal":[0,1,0],"offset":0,"axis":"x","action":"aim_x","min":-20,"max":20},{"kind":"pointer_plane_axis","normal":[0,1,0],"offset":0,"axis":"z","action":"aim_z","min":-20,"max":20}]}}},
 BODY:{"label":"Solver body","parent":null,"components":{"engine.transform3d@1":{"translation":[1,3,0],"rotation":[0,0,0,1],"scale":[0.7,0.7,0.7]},"engine.shape@1":{"kind":"box","color":[0.9,0.4,0.2]},"engine.rigid_body@1":{"kind":"dynamic","mass":1,"restitution":0.1,"friction":0.5,"velocity":[0,0,0],"gravity_scale":1},"engine.collider@1":{"shape":"box","sensor":false}}},
 BUTTON:{"label":"Native button","parent":null,"components":{"engine.ui@1":{"kind":"button","text":"Confirm","rect":[20,70,180,42],"font_size":20,"background":[0.15,0.25,0.45,1],"action":"confirm"}}},
 LABEL:{"label":"Native status","parent":null,"components":{"engine.ui@1":{"text":"Native fixture — A/D move, P pause, F5 save, F9 load","rect":[20,16,600,42],"font_size":18,"background":[0.04,0.05,0.09,0.9],"binding":{"resource":OBSERVATIONS,"pointer":"/confirmations","format":"Confirmations: {value}"}}}},
 AUDIO:{"label":"Native PCM tone","parent":null,"components":{"engine.audio_source@1":{"asset":audio,"gain":0.08,"looped":true,"spatial":false,"autoplay":true,"duration_ticks":60}}},
 "cb000000-0000-4000-8000-000000000006":{"label":"Orthographic follow camera","parent":null,"components":{"engine.follow_camera@1":{"target":MOVING,"projection":"orthographic","ortho_height":12,"distance":15}}},
 "cb000000-0000-4000-8000-000000000007":{"label":"Authored presentation environment","parent":null,"components":{"engine.render_pipeline@1":{"environment":{"light_direction":[-0.5,0.8,0.35],"light_color":[4.8,4.5,4.1],"ambient":[0.25,0.3,0.38],"fog_color":[0.08,0.12,0.18],"clear_color":[0.04,0.055,0.08],"exposure":1,"fog_density":0.003,"shadows":true}}}},
 "cb000000-0000-4000-8000-000000000008":{"label":"Capsule visual","parent":null,"components":{"engine.transform3d@1":{"translation":[-3,1,0],"rotation":[0,0,0,1],"scale":[1,2,1]},"engine.shape@1":{"kind":"capsule","color":[0.2,0.8,0.4]}}},
 "cb000000-0000-4000-8000-000000000009":{"label":"Cylinder visual","parent":null,"components":{"engine.transform3d@1":{"translation":[3,1,0],"rotation":[0,0,0,1],"scale":[1,2,1]},"engine.shape@1":{"kind":"cylinder","color":[0.8,0.6,0.2]}}},
 "cb000000-0000-4000-8000-000000000010":{"label":"Ring visual","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,2],"rotation":[0,0,0,1],"scale":[2,2,2]},"engine.shape@1":{"kind":"ring","color":[0.6,0.3,0.9]}}},
 "cb000000-0000-4000-8000-000000000011":{"label":"World progress","parent":null,"components":{
    "engine.ui@1":{"kind":"panel","rect":[0,-18,128,24],"background":[0,0,0.5,1]},
    "engine.ui_world_anchor@1":{"target":MOVING,"offset":[0,1.4,0],"pivot":[0.5,1]},
    "engine.ui_progress@1":{"value":0.5,"color":[0.1,0.8,0.2,1]}
 }},
 "cb000000-0000-4000-8000-000000000020":{"label":"Persistent debug lines and circle","parent":null,"components":{
    "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
    "engine.debug_draw@1":{"depth_test":false,"lines":[{"start":[-2,0,0],"end":[2,2,0],"color":[1,0.2,0.1]}],"circles":[{"center":[0,1,0],"normal":[0,0,1],"radius":1.5,"color":[0.1,0.7,1]}]}
 }}
 }})).unwrap()
}
pub fn replay(scene_json: &str, trace_json: &str) -> Result<Value, String> {
    replay_with_save(scene_json, trace_json, None)
}
pub fn replay_with_save(
    scene_json: &str,
    trace_json: &str,
    initial_save: Option<engine_runtime::SaveGame>,
) -> Result<Value, String> {
    let scene: Scene = serde_json::from_str(scene_json).map_err(|e| e.to_string())?;
    let mut sim = engine_runtime::Simulation::from_builder(application()?, scene, 1)?;
    let trace: Vec<Value> = serde_json::from_str(trace_json).map_err(|e| e.to_string())?;
    let mut saved = initial_save;
    let mut results = vec![];
    for item in trace {
        let op = &item["operation"];
        match op["op"].as_str() {
            Some("step") => sim
                .engine_mut()
                .step(serde_json::from_value(op["input"].clone()).map_err(|e| e.to_string())?)?,
            Some("pause") => sim
                .engine_mut()
                .set_player_paused(op["paused"].as_bool().ok_or("Missing paused")?)?,
            Some("save") => saved = Some(sim.save_game("Quick save")?),
            Some("load") => {
                sim = sim.saved_candidate(saved.clone().ok_or("No saved checkpoint")?)?;
                sim.engine_mut().set_player_paused(true)?;
            }
            _ => return Err("Unsupported fixture trace operation".into()),
        }
        results.push(json!({"checkpoint":sim.engine().checkpoint()?,"snapshot":serde_json::from_str::<Value>(&serde_json::to_string(&sim.engine().snapshot()?).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?,"session":null}));
    }
    Ok(json!({"passed":true,"states":results}))
}
