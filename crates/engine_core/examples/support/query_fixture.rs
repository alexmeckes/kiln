use engine_core::{Component, EngineBuilder, EngineWorld, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const VELOCITY: &str = "fixture.query_velocity@1";
pub const BOOST: &str = "fixture.query_boost@1";
pub const SLEEPING: &str = "fixture.query_sleeping@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct Velocity(pub f32);
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct Boost(pub f32);
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct Sleeping;
pub fn id(n: usize) -> String {
    format!("cb100000-0000-4000-8000-{n:012x}")
}
pub fn entity(n: usize) -> EntityDef {
    let mut components = BTreeMap::from([(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [n as f32, 0., 0.],
            ..Default::default()
        }),
    )]);
    if n.is_multiple_of(8) {
        components.insert(VELOCITY.into(), json!(Velocity(0.5)));
    }
    if n.is_multiple_of(16) {
        components.insert(BOOST.into(), json!(Boost(2.)));
    }
    if n.is_multiple_of(32) {
        components.insert(SLEEPING.into(), json!(Sleeping));
    }
    EntityDef {
        label: "Query fixture".into(),
        parent: None,
        components,
    }
}
pub fn scene(count: usize) -> Scene {
    Scene {
        schema_version: 1,
        id: "cb100000-0000-4000-8000-ffffffffffff".into(),
        label: "Typed query fixture".into(),
        entities: (0..count).map(|n| (id(n), entity(n))).collect(),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.register_component(VELOCITY, json!({}), |_: &Velocity| Ok(()))?;
    b.register_component(BOOST, json!({}), |_: &Boost| Ok(()))?;
    b.register_component(SLEEPING, json!({}), |_: &Sleeping| Ok(()))?;
    Ok(b)
}
/// Existing public loop: query one component, then filter and fetch the rest.
pub fn legacy_read(world: &EngineWorld) -> f32 {
    let mut total = 0.;
    for id in world.query::<Velocity>() {
        if world.get::<Sleeping>(&id).is_some() {
            continue;
        }
        let transform = world.get::<Transform>(&id).unwrap();
        let velocity = world.get::<Velocity>(&id).unwrap();
        let boost = world.get::<Boost>(&id).map_or(1., |b| b.0);
        total += transform.translation[0] + velocity.0 * boost;
    }
    total
}
