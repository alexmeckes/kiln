#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, Plugin, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub const BASE: &str = "7f000000-0000-4000-8000-000000000001";
pub const OTHER: &str = "7f000000-0000-4000-8000-000000000002";
pub const LAYER: &str = "7f000000-0000-4000-8000-000000000003";
pub const META: &str = "7f000000-0000-4000-8000-000000000004";
pub const FOCUS: &str = "7f000000-0000-4000-8000-000000000005";
pub const BODY: &str = "7f000000-0000-4000-8000-000000000006";
pub const FLOOR: &str = "7f000000-0000-4000-8000-000000000007";
pub const OUT: &str = "7f000000-0000-4000-8000-000000000008";
pub const BACK: &str = "7f000000-0000-4000-8000-000000000009";
pub const LOCAL: &str = "7f000000-0000-4000-8000-000000000010";
pub fn entity(label: &str, components: Value) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: serde_json::from_value(components).unwrap(),
    }
}
pub fn bundle() -> WorldBundle {
    let base = Scene {
        schema_version: 1,
        id: BASE.into(),
        label: "Composition contract".into(),
        entities: BTreeMap::from([
            (
                META.into(),
                entity(
                    "Metadata",
                    json!({WORLD:{"entry_scene":BASE,"scenes":{BASE:{"path":"scenes/base.scene.json"},OTHER:{"path":"scenes/other.scene.json"},LAYER:{"path":"scenes/layer.scene.json"}},"transitions":{OUT:{"label":"Leave","from":BASE,"to":OTHER},BACK:{"label":"Return","from":OTHER,"to":BASE}}},SCENE_LAYERS:{"layers":{LAYER:{"active_in":[BASE,OTHER],"initially_loaded":false}},"focus":FOCUS}}),
                ),
            ),
            (
                FOCUS.into(),
                entity(
                    "Persistent focus",
                    json!({"engine.transform3d@1":Transform::default(),PERSISTENT_ENTITY:{}}),
                ),
            ),
            (
                BODY.into(),
                entity(
                    "Falling body",
                    json!({"engine.transform3d@1":{"translation":[0,3,0],"rotation":[0,0,0,1],"scale":[0.5,0.5,0.5]},"engine.rigid_body@1":engine_physics::RigidBody::default(),"engine.collider@1":{"shape":"sphere","sensor":false}}),
                ),
            ),
        ]),
    };
    let other = Scene {
        schema_version: 1,
        id: OTHER.into(),
        label: "Second base".into(),
        entities: BTreeMap::new(),
    };
    let layer = Scene {
        schema_version: 1,
        id: LAYER.into(),
        label: "Additive floor".into(),
        entities: BTreeMap::from([
            (
                FLOOR.into(),
                entity(
                    "Floor",
                    json!({"engine.transform3d@1":Transform{scale:[8.,0.2,8.],..Transform::default()},"engine.rigid_body@1":engine_physics::RigidBody{kind:"fixed".into(),..engine_physics::RigidBody::default()},"engine.collider@1":{"shape":"box","sensor":false}}),
                ),
            ),
            (
                LOCAL.into(),
                entity(
                    "Local persistent entity",
                    json!({"engine.transform3d@1":{"translation":[4,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},PERSISTENT_ENTITY:{}}),
                ),
            ),
        ]),
    };
    WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: BASE.into(),
        scenes: BTreeMap::from([
            (BASE.into(), base),
            (OTHER.into(), other),
            (LAYER.into(), layer),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    engine_physics::PhysicsPlugin.build(&mut b)?;
    engine_physics2d::Physics2dPlugin.build(&mut b)?;
    FeaturesPlugin.build(&mut b)?;
    b.register_action("focus", "Move streaming focus", -1., 1.)?;
    b.add_system(SystemDescriptor::new("layers.controls"), |world, tick| {
        if let Some(focus) = world.get_mut::<Transform>(FOCUS) {
            focus.translation[0] += tick.input.action("focus");
        }
        Ok(())
    })?;
    Ok(b)
}
pub fn request(load: bool) -> SceneLayerRequest {
    let ids = BTreeSet::from([LAYER.into()]);
    if load {
        SceneLayerRequest {
            load: ids,
            unload: BTreeSet::new(),
        }
    } else {
        SceneLayerRequest {
            load: BTreeSet::new(),
            unload: ids,
        }
    }
}
pub fn run() -> Result<Value, String> {
    let source = bundle();
    let mut session =
        WorldSession::from_builder(source.clone(), 41, builder()?).map_err(|e| e.to_string())?;
    let before = session.snapshot()?;
    session
        .prepare_layers(request(true), session.status().epoch)
        .map_err(|e| e.to_string())?;
    if session.snapshot()? != before {
        return Err("Preparation changed authoritative source".into());
    }
    session.activate_pending().map_err(|e| e.to_string())?;
    let loaded = session.snapshot()?;
    for _ in 0..75 {
        session
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
    }
    let settled = session.snapshot()?;
    let y = session
        .active()
        .engine()
        .world()
        .get::<Transform>(BODY)
        .unwrap()
        .translation[1];
    if !(0.3..0.4).contains(&y) {
        return Err(format!("Loaded floor did not collide with base body: {y}"));
    }
    session
        .prepare_layers(request(false), session.status().epoch)
        .map_err(|e| e.to_string())?;
    session.activate_pending().map_err(|e| e.to_string())?;
    let unloaded = session.snapshot()?;
    let save = session
        .save_game("composition")
        .map_err(|e| e.to_string())?;
    let mut restored = WorldSession::from_builder_save(source, save.clone(), builder()?)
        .map_err(|e| e.to_string())?;
    for edge in [OUT, BACK] {
        for world in [&mut session, &mut restored] {
            world
                .prepare_transition(edge, world.status().epoch)
                .map_err(|e| e.to_string())?;
            world.activate_pending().map_err(|e| e.to_string())?;
        }
        if session.snapshot()? != restored.snapshot()? {
            return Err("Retained transition restore mismatch".into());
        }
    }
    session
        .prepare_layers(request(true), session.status().epoch)
        .map_err(|e| e.to_string())?;
    session.activate_pending().map_err(|e| e.to_string())?;
    Ok(
        json!({"catalog":session.active().engine().catalog(),"before":before,"loaded":loaded,"settled":settled,"unloaded":unloaded,"save":save,"returned":session.snapshot()?,"checkpoint":session.active().try_checkpoint()?}),
    )
}
