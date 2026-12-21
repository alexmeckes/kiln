//! Independent behavior/animation conformance: three producers, shared observers,
//! parameter-selected controller playback and overflowing diagnostic history.
#![allow(dead_code)]
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const SPRITE: &str = "ba000000-0000-4000-8000-000000000001";
pub const RIG_OWNER: &str = "ba000000-0000-4000-8000-000000000002";
pub const CONTROLLER: &str = "ba000000-0000-4000-8000-000000000003";
pub const OBSERVER: &str = "ba000000-0000-4000-8000-000000000004";

pub fn literal(value: Value) -> Value {
    let kind = if value.is_boolean() {
        "bool"
    } else if value.is_string() {
        "text"
    } else if value.is_i64() {
        "integer"
    } else {
        "number"
    };
    json!({"kind":"literal","value":{"type":kind,"value":value}})
}
pub fn call(capability: &str, arguments: &[(&str, Value)]) -> Value {
    json!({"capability":capability,"arguments":arguments.iter().map(|(name,value)|((*name).to_owned(),literal(value.clone()))).collect::<BTreeMap<_,_>>()})
}
fn behavior(prefix: &str, enter: Vec<Value>) -> Value {
    json!({"initial":"waiting","states":[
        {"name":"waiting","enter":enter,"transitions":[{"to":"marked","trigger":{"kind":"always"},"conditions":[call(&format!("{prefix}.marker"),&[("clip",json!("strike")),("marker",json!("hit"))])]}]},
        {"name":"marked","transitions":[{"to":"done","trigger":{"kind":"always"},"conditions":[call(&format!("{prefix}.finished_event"),&[("clip",json!("strike"))])]}]},
        {"name":"done"}
    ]})
}
fn rig() -> Value {
    json!({"autoplay":"idle","clips":{
        "idle":{"duration_ticks":4,"looped":true,"tracks":[{"joint":"joint","property":"translation","keys":[{"tick":0,"value":[0,0,0]}]}]},
        "strike":{"duration_ticks":2,"tracks":[{"joint":"joint","property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":2,"value":[0,1,0]}]}],"markers":[{"tick":1,"name":"hit"}]}
    }})
}
fn entity(label: &str, components: BTreeMap<String, Value>) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components,
    }
}
pub fn scene() -> Scene {
    let mut entities = BTreeMap::new();
    entities.insert(SPRITE.into(),entity("Sprite playback",BTreeMap::from([
        ("engine.transform3d@1".into(),json!(Transform::default())),
        ("engine.sprite@1".into(),json!({"texture":"a".repeat(64)})),
        (SPRITE_ANIMATION.into(),json!({"frames":{"one":{"uv_rect":[0,0,1,1]}},"clips":{"idle":{"looped":true,"frames":[{"frame":"one","duration_ticks":4}]},"strike":{"frames":[{"frame":"one","duration_ticks":1,"marker":"start"},{"frame":"one","duration_ticks":1,"marker":"hit"}]}},"initial_clip":"idle"})),
        (BEHAVIOR.into(),behavior("sprite",vec![call("sprite.set_clip",&[("clip",json!("strike")),("restart",json!(true))])]))
    ])));
    for (id, joint, controller) in [
        (RIG_OWNER, "ba000000-0000-4000-8000-000000000012", false),
        (CONTROLLER, "ba000000-0000-4000-8000-000000000013", true),
    ] {
        let mut source = rig();
        if controller {
            source["autoplay"] = Value::Null;
        }
        let mut components = BTreeMap::from([
            ("engine.transform3d@1".into(), json!(Transform::default())),
            (RIG.into(), source),
        ]);
        let enter = if controller {
            components.insert(ANIMATION_PARAMETERS.into(), json!({"values":{"mode":0.0}}));
            components.insert(ANIMATION_CONTROLLER.into(),json!({"initial":"idle","graphs":{"idle":{"root":"clip","nodes":{"clip":{"kind":"clip","clip":"idle"}}},"strike":{"root":"clip","nodes":{"clip":{"kind":"clip","clip":"strike"}}}},"states":{"idle":{"graph":"idle","events":{"kind":"none"}},"strike":{"graph":"strike","events":{"kind":"leaf","leaf":"clip"}}},"transitions":[{"from":"idle","to":"strike","priority":0,"conditions":[{"parameter":"mode","op":"gt","value":0}],"blend_ticks":0,"sync":{"kind":"restart"}}]}));
            vec![call(
                "animation.number",
                &[("name", json!("mode")), ("value", json!(1.0))],
            )]
        } else {
            vec![call(
                "rig.set_clip",
                &[
                    ("clip", json!("strike")),
                    ("restart", json!(true)),
                    ("fade_ticks", json!(0)),
                ],
            )]
        };
        components.insert(BEHAVIOR.into(), behavior("rig", enter));
        entities.insert(id.into(), entity("Rig playback", components));
        let mut joint_entity = entity(
            "Joint",
            BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    JOINT.into(),
                    json!({"rig":id,"name":"joint","rest":Transform::default()}),
                ),
            ]),
        );
        joint_entity.parent = Some(id.into());
        entities.insert(joint.into(), joint_entity);
    }
    let mut observer = behavior("sprite", Vec::new());
    observer["bindings"] = json!([{"name":"actor","entity_id":SPRITE}]);
    observer["states"][0]["transitions"][0]["conditions"][0]["target"] = json!("actor");
    observer["states"][1]["transitions"][0]["conditions"][0]["target"] = json!("actor");
    entities.insert(
        OBSERVER.into(),
        entity(
            "Independent observer",
            BTreeMap::from([(BEHAVIOR.into(), observer)]),
        ),
    );
    Scene {
        schema_version: 1,
        id: "ba000000-0000-4000-8000-000000000000".into(),
        label: "Behavior animation integration".into(),
        entities,
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_system(
        SystemDescriptor::new("animation_probe.history_noise")
            .after("features.sprite_animation")
            .after("features.rig")
            .after("features.animation_blend"),
        |world, _| {
            for _ in 0..300 {
                world.emit(
                    "probe.noise",
                    SPRITE,
                    None,
                    "diagnostic history is intentionally full",
                );
            }
            Ok(())
        },
    )?;
    Ok(builder)
}
pub fn engine() -> Result<Engine, String> {
    builder()?.build(scene(), 42)
}
pub fn report() -> Result<Value, String> {
    let mut run = engine()?;
    let catalog = builder()?.catalog();
    let mut snapshots = vec![run.snapshot()?];
    run.step(InputState::default())?;
    snapshots.push(run.snapshot()?);
    let checkpoint = run.checkpoint()?;
    run.advance(4, InputState::default())?;
    let expected = run.snapshot()?;
    run.restore(checkpoint.clone())?;
    for _ in 0..4 {
        run.step(InputState::default())?;
        snapshots.push(run.snapshot()?);
    }
    if run.snapshot()? != expected {
        return Err("Animation behavior checkpoint continuation diverged".into());
    }
    for id in [SPRITE, RIG_OWNER, CONTROLLER, OBSERVER] {
        if run
            .world()
            .get::<BehaviorState>(id)
            .is_none_or(|state| state.state != "done")
        {
            return Err(format!("Animation behavior {id} did not reach done"));
        }
    }
    Ok(
        json!({"catalog":catalog,"snapshots":snapshots,"checkpoint":checkpoint,"continued":expected}),
    )
}
