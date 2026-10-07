//! A game-owned consumer. The generic feature extracts intent, while this example
//! deliberately applies it to a nonphysical owner's parent-space translation.
#[path = "blend_demo.rs"]
#[allow(dead_code)] // This fixture reuses the base graph, not the additive demo entrypoint.
mod blend_demo;
pub use blend_demo::{HAND, HIP, ROOT, input};
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Consumer {
    pub last_tick: Option<u64>,
    pub total: [f32; 3],
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = blend_demo::builder()?;
    builder.register_resource(
        "root_motion_demo.consumer@1",
        Consumer {
            last_tick: None,
            total: [0.; 3],
        },
        |state| {
            if state.total.iter().all(|value| value.is_finite())
                && state
                    .last_tick
                    .is_none_or(|tick| tick <= engine_core::MAX_TICK)
            {
                Ok(())
            } else {
                Err("Invalid consumer accounting".into())
            }
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("root_motion_demo.consume")
            .after("features.animation_blend")
            .before("features.rig")
            .reads(ROOT_MOTION_STATE)
            .writes("root_motion_demo.consumer@1")
            .writes("engine.transform3d@1"),
        |world, context| {
            let output = world
                .get::<RootMotionState>(ROOT)
                .ok_or("Missing root-motion output")?;
            if output.sampled_tick != context.tick {
                return Err("Root-motion output is stale".into());
            }
            let delta = root_motion_parent_delta(world, ROOT)?;
            let consumer = world.resource_mut::<Consumer>().unwrap();
            if consumer.last_tick == Some(context.tick) {
                return Err("Example root-motion consumer ran twice in one tick".into());
            }
            consumer.last_tick = Some(context.tick);
            for (axis, value) in delta.iter().enumerate() {
                consumer.total[axis] += value;
            }
            let owner = world.get_mut::<Transform>(ROOT).unwrap();
            for (axis, value) in delta.iter().enumerate() {
                owner.translation[axis] += value;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}

pub fn scene() -> Scene {
    let mut scene = blend_demo::scene();
    scene.label = "Translation root motion with an explicit game consumer".into();
    let components = &mut scene.entities.get_mut(ROOT).unwrap().components;
    components.insert(
        ROOT_MOTION.into(),
        json!({"source_joint": HIP, "axes":[true,false,false]}),
    );
    // Absolute poses differ by 90 units. Switching their weights must not turn
    // that authored offset into character displacement.
    components.get_mut(RIG).unwrap()["clips"]["idle"]["tracks"][0]["keys"] =
        json!([{"tick":0,"value":[100,1,0]}]);
    components.get_mut(RIG).unwrap()["clips"]["run"]["tracks"][0]["keys"] = json!([
        {"tick":0,"value":[10,1,0]}, {"tick":4,"value":[14,5,0]}
    ]);
    scene
}
