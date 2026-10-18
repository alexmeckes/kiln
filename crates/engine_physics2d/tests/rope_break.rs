#[allow(dead_code)]
#[path = "../examples/support/rope_break.rs"]
mod fixture;
use engine_physics2d::*;
use serde_json::json;
#[test]
fn slack_tension_break_repair_and_saved_continuation() {
    fixture::run().unwrap();
}
#[test]
fn invalid_rope_and_break_thresholds_reject() {
    for change in [
        json!({"rope":null}),
        json!({"rope":{"max_length":0}}),
        json!({"kind":"fixed"}),
        json!({"break_threshold":{"linear_impulse":0,"angular_impulse":1}}),
    ] {
        let mut source = fixture::scene(false);
        let config = source
            .entities
            .get_mut(fixture::JOINT)
            .unwrap()
            .components
            .get_mut(PHYSICS_JOINT2D)
            .unwrap();
        for (key, value) in change.as_object().unwrap() {
            config[key] = value.clone();
        }
        assert!(fixture::builder().unwrap().build(source, 31).is_err());
    }
}

#[test]
fn angular_motor_load_breaks_and_latched_checkpoint_continues() {
    use engine_core::InputState;
    let mut source = fixture::scene(false);
    let config = source
        .entities
        .get_mut(fixture::JOINT)
        .unwrap()
        .components
        .get_mut(PHYSICS_JOINT2D)
        .unwrap();
    *config = json!({"kind":"revolute","body_a":fixture::A,"body_b":fixture::B,
        "motor":{"target_position":0,"target_velocity":3,"stiffness":0,"damping":10,"max_force":100},
        "break_threshold":{"linear_impulse":1000000,"angular_impulse":0.000001}});
    let mut run = fixture::builder()
        .unwrap()
        .build(source.clone(), 31)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let state = run.world().get::<JointState2d>(fixture::JOINT).unwrap();
    assert!(
        state.broken && state.angular_impulse >= 0.000001,
        "{state:?}"
    );
    let mut restored = fixture::builder().unwrap().build(source, 31).unwrap();
    restored.restore(run.checkpoint().unwrap()).unwrap();
    for _ in 0..30 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}
