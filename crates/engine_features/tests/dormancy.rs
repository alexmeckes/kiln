//! Reuse independently authored subsystem fixtures to exercise clock declarations
//! against their ordinary restore validators, including pre-first-tick states.
#[path = "../examples/support/controller_conformance.rs"]
mod controller;
#[path = "../examples/support/ik_demo.rs"]
mod ik;
#[path = "../examples/support/root_motion_demo.rs"]
mod motion;
#[path = "../examples/support/behavior_animation.rs"]
mod observation;
#[path = "../examples/support/particles.rs"]
mod particles;
#[path = "../examples/support/trails.rs"]
mod trails;
use engine_core::{ClockFields, EngineBuilder, InputState};
use engine_features::{ParticleEmitter, TrailEmitter};

fn check(builder: EngineBuilder, scene: engine_model::Scene, input: InputState) {
    for count in [0, 1, 7] {
        let mut engine = builder.clone().build(scene.clone(), 41).unwrap();
        for _ in 0..count {
            engine.step(input.clone()).unwrap();
        }
        let original = engine.snapshot().unwrap();
        let mut resumed = engine.dormant_candidate(count + 40).unwrap();
        assert_eq!(engine.snapshot().unwrap(), original);
        let mut restored = resumed
            .restored_candidate(resumed.checkpoint().unwrap())
            .unwrap();
        for _ in 0..4 {
            resumed.step(input.clone()).unwrap();
            restored.step(input.clone()).unwrap();
            assert_eq!(resumed.snapshot().unwrap(), restored.snapshot().unwrap());
        }
    }
}
#[test]
fn root_motion_and_controller_clocks_resume_with_ik_and_observations() {
    let mut builder = motion::builder().unwrap();
    builder
        .register_resource_clock_fields::<motion::Consumer>(
            "root_motion_demo.consumer@1",
            ClockFields::new(&["/last_tick"]),
        )
        .unwrap();
    let motion_scene = motion::scene();
    assert!(motion_scene.entities.contains_key(motion::HAND));
    check(builder, motion_scene, motion::input(&[("speed", 1.)]));
    let mut builder = controller::builder().unwrap();
    builder
        .register_resource_clock_fields::<controller::Consumption>(
            "controller_probe.consumption@1",
            ClockFields::new(&["/last_tick"]),
        )
        .unwrap();
    check(
        builder,
        controller::scene(),
        controller::input(&[("speed", 1.)]),
    );
    check(
        ik::builder().unwrap(),
        ik::scene(true),
        InputState::default(),
    );
    check(
        observation::builder().unwrap(),
        observation::scene(),
        InputState::default(),
    );
}
#[test]
fn particle_birth_and_trail_history_clocks_resume_without_aging() {
    check(
        particles::builder().unwrap(),
        particles::scene(ParticleEmitter::default()),
        particles::input("burst"),
    );
    check(
        trails::builder().unwrap(),
        trails::scene(TrailEmitter::default()),
        trails::input(&["move"]),
    );
}
