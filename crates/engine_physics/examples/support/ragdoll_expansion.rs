#[allow(dead_code)]
#[path = "physical_characters.rs"]
mod original;
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_features::*;
use engine_physics::*;
pub use original::{BODY_A, BODY_B, RIG_ID};
use serde_json::{Value, json};
pub fn scene() -> engine_model::Scene {
    let mut scene = original::scene();
    scene.entities.remove(original::CAR);
    let root = &mut scene.entities.get_mut(RIG_ID).unwrap().components;
    let rig = root.get_mut(RIG).unwrap();
    let clip = rig["clips"]["idle"].clone();
    for alias in ["face_up", "face_down", "side"] {
        rig["clips"][alias] = clip.clone();
    }
    root.insert(
        RAGDOLL_BALANCE.into(),
        json!(RagdollBalance {
            root: BODY_A.into(),
            supports: vec![BODY_A.into(), BODY_B.into()],
            rotation: [0., 0., 0., 1.],
            height: 0.7,
            position_gain: 20.,
            velocity_damping: 8.,
            angular_gain: 10.,
            angular_damping: 3.,
            max_force: 30.,
            max_torque: 5.,
            enabled: true
        }),
    );
    root.insert(
        RAGDOLL_RECOVERY.into(),
        json!(RagdollRecovery {
            body: BODY_A.into(),
            front_axis: [0., 0., 1.],
            up: [0., 1., 0.],
            face_up_clip: "face_up".into(),
            face_down_clip: "face_down".into(),
            side_clip: "side".into(),
            side_threshold: 0.3,
            fade_ticks: 12
        }),
    );
    scene
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.add_plugin(PhysicsRagdollPlugin).unwrap();
    for name in ["fall", "recover", "disable"] {
        b.register_action(name, name, 0., 1.).unwrap();
    }
    b.add_system(
        SystemDescriptor::new("fixture.control").before("physics.ragdoll.controls"),
        |world, ctx| {
            if ctx.input.action("fall") > 0. {
                request_ragdoll(world, RIG_ID, RagdollRequest::Physical)?;
            }
            if ctx.input.action("recover") > 0. {
                request_ragdoll(world, RIG_ID, RagdollRequest::RecoverAutomatic)?;
            }
            if ctx.input.action("disable") > 0. {
                world.get_mut::<RagdollBalance>(RIG_ID).unwrap().enabled = false;
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
fn input(name: &str) -> InputState {
    InputState {
        actions: [(name.into(), 1.)].into(),
        ..Default::default()
    }
}
pub fn run() -> Result<Value, String> {
    let source = scene();
    let mut engine = builder().build(source.clone(), 5)?;
    engine.step(input("fall"))?;
    let airborne = engine
        .world()
        .get::<RagdollBalanceState>(RIG_ID)
        .unwrap()
        .clone();
    assert_eq!(airborne.sample.as_ref().unwrap().impulse, [0.; 3]);
    let mut contacts = Vec::new();
    for _ in 0..120 {
        engine.step(InputState::default())?;
        let state = engine.world().get::<RagdollBalanceState>(RIG_ID).unwrap();
        let sample = state.sample.as_ref().unwrap();
        assert!(glam::Vec3::from_array(sample.impulse).length() <= 0.50001);
        assert!(glam::Vec3::from_array(sample.angular_impulse).length() <= 5. / 60. + 0.00001);
        if !sample.supports.is_empty() {
            contacts.push(state.clone());
        }
    }
    assert!(!contacts.is_empty(), "No actual support contacts sampled");
    assert!(
        contacts
            .iter()
            .any(|s| s.sample.as_ref().unwrap().impulse != [0.; 3])
    );
    let save = engine.checkpoint()?;
    let mut restored = builder().restore_checkpoint(source, save.clone())?;
    for _ in 0..10 {
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(engine.snapshot()?, restored.snapshot()?);
    }
    let mut choices = Vec::new();
    let rotation = glam::Quat::from_array(
        engine
            .world()
            .get::<engine_core::Transform>(BODY_A)
            .unwrap()
            .rotation,
    );
    for (direction, expected) in [
        (glam::Vec3::Y, "face_up"),
        (-glam::Vec3::Y, "face_down"),
        (glam::Vec3::X, "side"),
    ] {
        let mut selected = engine.edited_candidate(|world| {
            world.get_mut::<RagdollRecovery>(RIG_ID).unwrap().front_axis =
                (rotation.inverse() * direction).normalize().to_array();
            request_ragdoll(world, RIG_ID, RagdollRequest::RecoverAutomatic)
        })?;
        let pending = selected.checkpoint()?;
        let mut continuation = builder().restore_checkpoint(scene(), pending)?;
        selected.step(InputState::default())?;
        continuation.step(InputState::default())?;
        assert_eq!(selected.snapshot()?, continuation.snapshot()?);
        let state = selected
            .world()
            .get::<RagdollRecoveryState>(RIG_ID)
            .unwrap();
        assert_eq!(state.sample.as_ref().unwrap().selected_clip, expected);
        choices.push(state.clone());
    }
    engine.step(input("disable"))?;
    restored.step(input("disable"))?;
    assert_eq!(
        engine
            .world()
            .get::<RagdollBalanceState>(RIG_ID)
            .unwrap()
            .sample
            .as_ref()
            .unwrap()
            .impulse,
        [0.; 3]
    );
    engine.step(input("recover"))?;
    restored.step(input("recover"))?;
    let recovery = engine
        .world()
        .get::<RagdollRecoveryState>(RIG_ID)
        .unwrap()
        .clone();
    let s = recovery.sample.as_ref().unwrap();
    assert_eq!(
        s.selected_clip,
        if s.facing_up > 0.3 {
            "face_up"
        } else if s.facing_up < -0.3 {
            "face_down"
        } else {
            "side"
        }
    );
    assert_eq!(
        engine.world().get::<RagdollState>(RIG_ID).unwrap().mode,
        RagdollMode::Animated
    );
    for _ in 0..15 {
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(engine.snapshot()?, restored.snapshot()?);
    }
    let mut source = original::scene();
    source.entities.remove(original::CAR);
    source.entities.remove(BODY_A);
    source.entities.remove(BODY_B);
    source.entities.remove(original::JOINT_ID);
    source
        .entities
        .get_mut(RIG_ID)
        .unwrap()
        .components
        .remove(RAGDOLL);
    let fitted = prepare_ragdoll_fit(&source, RIG_ID, &RagdollFitOptions::default())?;
    assert_eq!(
        fitted,
        prepare_ragdoll_fit(&source, RIG_ID, &RagdollFitOptions::default())?
    );
    assert_eq!(fitted.bodies.len(), 2);
    assert_eq!(fitted.bodies[0].shape, "capsule");
    assert_eq!(fitted.bodies[1].shape, "sphere");
    let mut candidate = source.clone();
    candidate.entities.extend(fitted.entities.clone());
    candidate
        .entities
        .get_mut(RIG_ID)
        .unwrap()
        .components
        .insert(RAGDOLL.into(), json!(&fitted.ragdoll));
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsRagdollPlugin)?;
    let fitted_engine = b.build(candidate, 1)?;
    Ok(
        json!({"airborne":airborne,"contacts":contacts,"checkpoint":save,"recovery":recovery,"choices":choices,"final":engine.snapshot()?,"fitting":fitted,"fitted_snapshot":fitted_engine.snapshot()?}),
    )
}
