#![allow(dead_code)]
use engine_core::{EngineBuilder, Plugin, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const SENSOR: &str = "79100000-0000-4000-8000-000000000001";
pub const TARGET: &str = "79100000-0000-4000-8000-000000000002";
pub const OTHER: &str = "79100000-0000-4000-8000-000000000003";
pub const WALL: &str = "79100000-0000-4000-8000-000000000004";
pub fn scene() -> Scene {
    let entity = |components| EntityDef {
        label: "Perception fixture".into(),
        parent: None,
        components: serde_json::from_value(components).unwrap(),
    };
    Scene {
        schema_version: 1,
        id: "79100000-0000-4000-8000-000000000000".into(),
        label: "Perception fixture".into(),
        entities: BTreeMap::from([
            (
                SENSOR.into(),
                entity(
                    json!({engine_model::TRANSFORM:Transform::default(),PERCEPTION:{"range":10,"forward":[1,0,0],"cone_cos":0.5,"memory_ticks":3}}),
                ),
            ),
            (
                TARGET.into(),
                entity(
                    json!({engine_model::TRANSFORM:Transform{translation:[4.,0.,0.],..Default::default()},PERCEPTION_TARGET:{}}),
                ),
            ),
            (
                OTHER.into(),
                entity(
                    json!({engine_model::TRANSFORM:Transform{translation:[-4.,0.,0.],..Default::default()},PERCEPTION_TARGET:{}}),
                ),
            ),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    FeaturesPlugin.build(&mut b)?;
    PerceptionPlugin.build(&mut b)?;
    Ok(b)
}
pub fn run(mut b: EngineBuilder, source: Scene) -> Result<Value, String> {
    b.add_system(
        engine_core::SystemDescriptor::new("perception.fixture.read").before("features.perception"),
        |w, c| {
            if c.tick > 1 && perception_observation(w, SENSOR, c.tick)?.is_none() {
                return Err("Prior tick unavailable to consumer".into());
            }
            Ok(())
        },
    )?;
    let mut e = b.build(source, 23)?;
    e.step(Default::default())?;
    let visible = inspect_perception(e.world(), SENSOR)?;
    if visible.selected.as_deref() != Some(TARGET) {
        return Err("Cone did not select visible target".into());
    }
    e = e.edited_candidate(|w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation = [0., 5., 0.];
        emit_perception_sound(w, OTHER, [-4., 0., 0.], 10., 1., 1)?;
        Ok(())
    })?;
    let saved = e.checkpoint()?;
    let mut r = e.restored_candidate(saved.clone())?;
    let mut samples = vec![];
    for _ in 0..5 {
        e.step(Default::default())?;
        r.step(Default::default())?;
        if e.snapshot()? != r.snapshot()? || e.checkpoint()? != r.checkpoint()? {
            return Err("Perception save continuation diverged".into());
        }
        samples.push(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?,"perception":inspect_perception(e.world(),SENSOR)?}));
    }
    if !inspect_perception(e.world(), SENSOR)?.memories.is_empty() {
        return Err("Memory failed to expire".into());
    }
    Ok(json!({"visible":visible,"saved":saved,"samples":samples}))
}

pub fn physical_scene(xy: bool) -> Scene {
    let mut s = scene();
    let sensor = s
        .entities
        .get_mut(SENSOR)
        .unwrap()
        .components
        .get_mut(PERCEPTION)
        .unwrap();
    sensor["occlusion"] = json!(true);
    sensor["dimension"] = json!(if xy { "xy" } else { "xyz" });
    let mut components = BTreeMap::from([(
        engine_model::TRANSFORM.into(),
        json!(Transform {
            translation: [2., 0., 0.],
            scale: [0.5, 2., 2.],
            ..Default::default()
        }),
    )]);
    if xy {
        components.insert("engine.rigid_body2d@1".into(), json!({"kind":"fixed"}));
        components.insert("engine.collider2d@1".into(), json!({"shape":"box"}));
    } else {
        components.insert(
            "engine.rigid_body@1".into(),
            json!({"kind":"fixed","mass":1,"restitution":0,"friction":0,"velocity":[0,0,0],"gravity_scale":0}),
        );
        components.insert(
            "engine.collider@1".into(),
            json!({"shape":"box","sensor":false}),
        );
    }
    s.entities.insert(
        WALL.into(),
        EntityDef {
            label: "Sight blocker".into(),
            parent: None,
            components,
        },
    );
    s
}
pub fn physical_run(b: EngineBuilder, xy: bool) -> Result<Value, String> {
    let mut e = b.build(physical_scene(xy), 23)?;
    e.step(Default::default())?;
    let blocked = inspect_perception(e.world(), SENSOR)?;
    if blocked.selected.is_some() {
        return Err("Physical wall did not block sight".into());
    }
    e = e.edited_candidate(|w| {
        w.get_mut::<Transform>(WALL).unwrap().translation[1] = 10.;
        Ok(())
    })?;
    let saved = e.checkpoint()?;
    let mut r = e.restored_candidate(saved.clone())?;
    let mut samples = vec![];
    for _ in 0..4 {
        e.step(Default::default())?;
        r.step(Default::default())?;
        let sight = inspect_perception(e.world(), SENSOR)?;
        if sight.selected.as_deref() != Some(TARGET)
            || e.snapshot()? != r.snapshot()?
            || e.checkpoint()? != r.checkpoint()?
        {
            return Err("Physical sight/restore failed".into());
        }
        samples.push(
            json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?,"perception":sight}),
        );
    }
    Ok(json!({"blocked":blocked,"saved":saved,"samples":samples}))
}
#[cfg(test)]
pub fn physical_filters(builder: fn() -> Result<EngineBuilder, String>, xy: bool) {
    for sensor in [true, false] {
        let mut source = physical_scene(xy);
        if sensor {
            source
                .entities
                .get_mut(WALL)
                .unwrap()
                .components
                .get_mut(if xy {
                    "engine.collider2d@1"
                } else {
                    "engine.collider@1"
                })
                .unwrap()["sensor"] = json!(true);
        } else {
            source
                .entities
                .get_mut(SENSOR)
                .unwrap()
                .components
                .get_mut(PERCEPTION)
                .unwrap()["filter"] = json!(0);
        }
        let mut e = builder().unwrap().build(source, 23).unwrap();
        e.step(Default::default()).unwrap();
        assert_eq!(
            inspect_perception(e.world(), SENSOR)
                .unwrap()
                .selected
                .as_deref(),
            Some(TARGET)
        );
    }
}
