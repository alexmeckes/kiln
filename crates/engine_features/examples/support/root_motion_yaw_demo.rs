//! Explicit game-owned turning consumer, shared by native/Wasm and behavior tests.
#[path = "blend_demo.rs"]
#[allow(dead_code)]
// The combined conformance example loads both independently usable fixtures.
#[allow(clippy::duplicate_mod)]
mod blend_demo;
pub use blend_demo::{HIP, ROOT, input};
use engine_core::{EngineBuilder, SystemDescriptor};
use engine_features::*;
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Consumption {
    pub last_tick: Option<u64>,
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = blend_demo::builder()?;
    builder.register_resource(
        "yaw_demo.consumption@1",
        Consumption { last_tick: None },
        |state| {
            if state
                .last_tick
                .is_none_or(|tick| tick <= engine_core::MAX_TICK)
            {
                Ok(())
            } else {
                Err("Invalid yaw consumer tick".into())
            }
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("yaw_demo.consume")
            .after("features.animation_blend")
            .before("features.rig")
            .reads(ROOT_MOTION_STATE)
            .writes("engine.transform3d@1")
            .writes("yaw_demo.consumption@1"),
        |world, context| {
            let previous = world.resource::<Consumption>().unwrap().last_tick;
            let candidate = root_motion_parent_transform(world, ROOT, previous)?;
            // Only this game system chooses to apply intent. Failed preparation
            // leaves both the transform and the consumption accounting untouched.
            world.insert(ROOT, candidate)?;
            world.resource_mut::<Consumption>().unwrap().last_tick = Some(context.tick);
            Ok(())
        },
    )?;
    Ok(builder)
}

pub fn scene() -> Scene {
    let mut scene = blend_demo::scene();
    scene.label = "Body-frame curved root motion with explicit yaw consumption".into();
    let components = &mut scene.entities.get_mut(ROOT).unwrap().components;
    components.insert(
        ROOT_MOTION.into(),
        json!({
            "source_joint": HIP,
            "axes": [true, false, true],
            "yaw": true
        }),
    );
    let half = std::f32::consts::FRAC_1_SQRT_2;
    components.get_mut(RIG).unwrap()["clips"]["run"] = json!({
        "duration_ticks": 4,
        "looped": true,
        "tracks": [
            {
                "joint": "hip", "property": "translation",
                "keys": [
                    {"tick": 0, "value": [0, 1, 0]},
                    {"tick": 1, "value": [0, 1, -1]},
                    {"tick": 2, "value": [-1, 1, -1]},
                    {"tick": 3, "value": [-1, 1, 0]},
                    {"tick": 4, "value": [0, 1, 0]}
                ]
            },
            {
                "joint": "hip", "property": "rotation",
                "keys": [
                    {"tick": 0, "value": [0, 0, 0, 1]},
                    {"tick": 1, "value": [0, half, 0, half]},
                    {"tick": 2, "value": [0, 1, 0, 0]},
                    {"tick": 3, "value": [0, half, 0, -half]},
                    {"tick": 4, "value": [0, 0, 0, -1]}
                ]
            }
        ]
    });
    scene
}
