//! Constraints consume the same tick's completed physics, independent of plugin order.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{FeaturesPlugin, TRANSFORM_CONSTRAINT, TransformConstraintState};
use engine_model::Scene;
use engine_physics::{COLLIDER, Collider, PhysicsPlugin, RIGID_BODY, RigidBody};
use serde_json::json;

const TARGET: &str = "ba8b0000-0000-4000-8000-000000000001";
const VISUAL: &str = "ba8b0000-0000-4000-8000-000000000002";

fn builder(features_first: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    if features_first {
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(PhysicsPlugin).unwrap();
    } else {
        builder.add_plugin(PhysicsPlugin).unwrap();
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
                RIGID_BODY:json!(RigidBody {velocity:[60.,0.,0.],gravity_scale:0.,..Default::default()}),COLLIDER:json!(Collider {shape:"box".into(),sensor:false})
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
