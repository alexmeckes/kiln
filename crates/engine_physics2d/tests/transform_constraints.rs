//! Constraints consume the same tick's completed physics, independent of plugin order.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{FeaturesPlugin, TRANSFORM_CONSTRAINT, TransformConstraintState};
use engine_model::Scene;
use engine_physics2d::{COLLIDER2D, Collider2d, Physics2dPlugin, RIGID_BODY2D, RigidBody2d};
use serde_json::json;

const TARGET: &str = "ba8b0000-0000-4000-8000-000000000001";
const VISUAL: &str = "ba8b0000-0000-4000-8000-000000000002";

fn builder(features_first: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    if features_first {
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(Physics2dPlugin).unwrap();
    } else {
        builder.add_plugin(Physics2dPlugin).unwrap();
        builder.add_plugin(FeaturesPlugin).unwrap();
    }
    builder
}
fn scene() -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"ba8b0000-0000-4000-8000-000000000000","label":"Completed physics constraint target",
        "entities":{
            TARGET:{"label":"Moving physical target","components":{
                "engine.transform3d@1":Transform::default(),
                RIGID_BODY2D:json!(RigidBody2d {velocity:[60.,0.],gravity_scale:0.,..Default::default()}),COLLIDER2D:json!(Collider2d::default())
            }},
            VISUAL:{"label":"Nonphysical visual copy","components":{
                "engine.transform3d@1":Transform::default(),
                TRANSFORM_CONSTRAINT:{"target":TARGET,"position":{}}
            }}
        }
    })).unwrap()
}

#[test]
fn target_motion_is_observed_after_completed_solver_in_both_plugin_orders() {
    for features_first in [false, true] {
        let mut run = builder(features_first).build(scene(), 29).unwrap();
        run.step(InputState::default()).unwrap();
        let target = run.world().get::<Transform>(TARGET).unwrap().translation;
        assert!(
            (target[0] - 1.).abs() < 0.00002,
            "physical target must actually move: {target:?}"
        );
        assert_eq!(
            run.world().get::<Transform>(VISUAL).unwrap().translation,
            target,
            "constraint sampled previous physics tick (features_first={features_first})"
        );
        assert_eq!(
            run.world()
                .get::<TransformConstraintState>(VISUAL)
                .unwrap()
                .target_world
                .translation,
            target
        );
        let wire = serde_json::to_string(&run.checkpoint().unwrap()).unwrap();
        let mut restored = builder(features_first)
            .restore_checkpoint(scene(), serde_json::from_str(&wire).unwrap())
            .unwrap();
        for _ in 0..3 {
            run.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                run.world().get::<Transform>(VISUAL).unwrap().translation,
                run.world().get::<Transform>(TARGET).unwrap().translation
            );
            assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
            assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}

#[test]
fn damped_visual_uses_completed_physical_target_and_restores_momentum() {
    for features_first in [false, true] {
        let mut source = scene();
        source
            .entities
            .get_mut(VISUAL)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()["position"]["damping"] = json!({"response_seconds":0.5,"max_speed":100});
        let mut run = builder(features_first).build(source.clone(), 29).unwrap();
        run.step(InputState::default()).unwrap();
        let position = run.world().get::<Transform>(VISUAL).unwrap().translation;
        assert!(
            position[0] > 0.002 && position[0] < 0.0023,
            "follower must damp toward this tick's physical x=1 target: {position:?}"
        );
        let state = run.world().get::<TransformConstraintState>(VISUAL).unwrap();
        assert_eq!(
            state.target_world.translation,
            run.world().get::<Transform>(TARGET).unwrap().translation
        );
        assert!(state.damping.as_ref().unwrap().output_velocity[0] > 0.);
        let wire = serde_json::to_string(&run.checkpoint().unwrap()).unwrap();
        let mut restored = builder(features_first)
            .restore_checkpoint(source, serde_json::from_str(&wire).unwrap())
            .unwrap();
        for _ in 0..4 {
            run.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}

#[test]
fn angular_follow_reads_completed_physical_rotation_in_both_plugin_orders() {
    for features_first in [false, true] {
        let mut source = scene();
        source
            .entities
            .get_mut(TARGET)
            .unwrap()
            .components
            .get_mut(RIGID_BODY2D)
            .unwrap()["angular_velocity"] = json!(6.);
        source
            .entities
            .get_mut(VISUAL)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()["rotation"] = json!({
            "kind":"copy","damping":{"response_seconds":0.5,"max_angular_speed":4.}
        });
        let mut run = builder(features_first).build(source.clone(), 29).unwrap();
        run.step(InputState::default()).unwrap();
        let target = run.world().get::<Transform>(TARGET).unwrap().rotation;
        let visual = run.world().get::<Transform>(VISUAL).unwrap().rotation;
        assert!(target[2] > 0.04, "physical target must rotate this tick");
        assert!(
            visual[2] > 0. && visual[2] < target[2],
            "visual must damp toward completed rotation"
        );
        let sampled = run.world().get::<TransformConstraintState>(VISUAL).unwrap();
        assert!(sampled.angular_damping.as_ref().unwrap().output_velocity[2] > 0.);
        let wire = serde_json::to_string(&run.checkpoint().unwrap()).unwrap();
        let mut restored = builder(features_first)
            .restore_checkpoint(source, serde_json::from_str(&wire).unwrap())
            .unwrap();
        for _ in 0..4 {
            run.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}
