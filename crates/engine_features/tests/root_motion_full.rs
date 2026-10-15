#[path = "../examples/support/root_motion_full_demo.rs"]
mod demo;
use engine_core::Transform;
use engine_features::*;
use glam::{Quat, Vec3};
use serde_json::json;
#[test]
fn noncommuting_xyz_curves_loop_without_double_turn_and_restore_exactly() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 31).unwrap();
    let positions = [[0., 1., -1.], [1., 2., -1.], [1., 1., 0.], [0.; 3]];
    let rotations = [
        Quat::from_rotation_x(0.6),
        Quat::from_rotation_x(0.6) * Quat::from_rotation_z(0.8),
        Quat::from_rotation_z(-0.2),
        Quat::IDENTITY,
    ];
    for tick in 0..40 {
        engine.step(demo::input(&[("speed", 1.)])).unwrap();
        let transform = engine.world().get::<Transform>(demo::ROOT).unwrap();
        assert!(
            (Vec3::from_array(transform.translation) - Vec3::from_array(positions[tick % 4]))
                .length()
                < 1e-4,
            "tick{tick}: {transform:?}"
        );
        assert!(
            Quat::from_array(transform.rotation)
                .dot(rotations[tick % 4])
                .abs()
                > 1. - 1e-5
        );
        assert_eq!(
            engine.world().get::<Transform>(demo::HIP).unwrap().rotation,
            [0., 0., 0., 1.]
        );
        assert!(resolved_root_motion_intent(engine.world(), demo::ROOT).is_err());
        assert!(resolved_root_motion_pose_intent(engine.world(), demo::ROOT).is_ok());
    }
    demo::proof().unwrap();
}
#[test]
fn full_rotation_rejects_partial_axes_yaw_and_off_center_pivots() {
    for bad in [
        json!({"axes":[true,false,true],"rotation":true}),
        json!({"axes":[true,true,true],"rotation":true,"yaw":true}),
    ] {
        let mut scene = demo::scene();
        let d = scene
            .entities
            .get_mut(demo::ROOT)
            .unwrap()
            .components
            .get_mut(ROOT_MOTION)
            .unwrap();
        for (key, value) in bad.as_object().unwrap() {
            d[key] = value.clone();
        }
        assert!(demo::builder().unwrap().build(scene, 31).is_err());
    }
    let mut scene = demo::scene();
    scene
        .entities
        .get_mut(demo::HIP)
        .unwrap()
        .components
        .get_mut(JOINT)
        .unwrap()["rest"]["translation"] = json!([0, 1, 0]);
    assert!(demo::builder().unwrap().build(scene, 31).is_err());
}
#[test]
fn rotation_only_antipodal_keys_and_tampered_save() {
    let mut scene = demo::scene();
    let c = &mut scene.entities.get_mut(demo::ROOT).unwrap().components;
    c.get_mut(ROOT_MOTION).unwrap()["axes"] = json!([false, false, false]);
    for key in c.get_mut(RIG).unwrap()["clips"]["run"]["tracks"][1]["keys"]
        .as_array_mut()
        .unwrap()
    {
        let q: [f32; 4] = serde_json::from_value(key["value"].clone()).unwrap();
        key["value"] = json!(q.map(|v| -v));
    }
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    engine.step(demo::input(&[("speed", 1.)])).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::ROOT)
            .unwrap()
            .translation,
        [0.; 3]
    );
    let mut save = engine.checkpoint().unwrap();
    save.scene
        .entities
        .get_mut(demo::ROOT)
        .unwrap()
        .components
        .get_mut(ROOT_MOTION_STATE)
        .unwrap()["delta_rotation"] = json!([0, 0, 0, 1]);
    save.checksum = engine_core::canonical_hash(&(
        save.format,
        &save.engine,
        &save.catalog_hash,
        &save.scene_revision,
        save.tick,
        save.seed,
        &save.scene,
        &save.resources,
        &save.events,
    ))
    .unwrap();
    assert!(engine.restore(save).is_err());
}

#[test]
fn full_rotation_blends_shortest_vectors_and_pause_freezes_consumed_pose() {
    let mut scene = demo::scene();
    let components = &mut scene.entities.get_mut(demo::ROOT).unwrap().components;
    let graph = components.get_mut(ANIMATION_BLEND_GRAPH).unwrap();
    // The existing fixture's 1D speed space combines idle and run; the hip is
    // excluded from its upper-body override layer.
    let _ = graph;
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    engine.step(demo::input(&[("speed", 0.5)])).unwrap();
    let output = engine.world().get::<RootMotionState>(demo::ROOT).unwrap();
    assert!(
        Quat::from_array(output.delta_rotation)
            .dot(Quat::from_rotation_x(0.3))
            .abs()
            > 1. - 1e-5
    );
    let pose = engine.world().get::<Transform>(demo::ROOT).unwrap().clone();
    engine
        .step(demo::input(&[("pause", 1.), ("speed", 1.)]))
        .unwrap();
    engine.step(demo::input(&[("speed", 1.)])).unwrap();
    assert_eq!(*engine.world().get::<Transform>(demo::ROOT).unwrap(), pose);
    assert_eq!(
        engine
            .world()
            .get::<RootMotionState>(demo::ROOT)
            .unwrap()
            .delta_rotation,
        [0., 0., 0., 1.]
    );
    let saved = engine.checkpoint().unwrap();
    engine
        .step(demo::input(&[("resume", 1.), ("speed", 1.)]))
        .unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(saved).unwrap();
    engine
        .step(demo::input(&[("resume", 1.), ("speed", 1.)]))
        .unwrap();
    assert_eq!(expected, engine.snapshot().unwrap());
}

#[allow(dead_code)]
#[path = "../examples/support/controller_conformance.rs"]
mod controller;
#[test]
fn synchronized_xyz_interval_composes_noncommuting_turns_and_travel() {
    let mut scene = controller::scene();
    let components = &mut scene
        .entities
        .get_mut(controller::OWNER)
        .unwrap()
        .components;
    let definition = components.get_mut(ROOT_MOTION).unwrap();
    definition["axes"] = json!([true, true, true]);
    definition["yaw"] = json!(false);
    definition["rotation"] = json!(true);
    let initial = Quat::from_rotation_z(0.4);
    let end = initial * Quat::from_rotation_x(0.8) * Quat::from_rotation_y(0.4);
    components.get_mut(RIG).unwrap()["clips"]["long"]["tracks"] = json!([
        {"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":12,"value":[1.2,2.4,-1.2]}]},
        {"joint":"hip","property":"rotation","keys":[{"tick":0,"value":initial.to_array()},{"tick":12,"value":end.to_array()}]}
    ]);
    let mut engine = controller::builder().unwrap().build(scene, 43).unwrap();
    engine.step(controller::input(&[("speed", 1.)])).unwrap();
    let output = engine
        .world()
        .get::<RootMotionState>(controller::OWNER)
        .unwrap();
    assert!(
        (Vec3::from_array(output.delta) - initial.conjugate() * Vec3::new(0.3, 0.6, -0.3)).length()
            < 1e-5
    );
    let q = initial.conjugate() * initial.slerp(end, 0.25);
    assert!(Quat::from_array(output.delta_rotation).dot(q).abs() > 1. - 1e-5);
    let saved = engine.checkpoint().unwrap();
    engine
        .advance(11, controller::input(&[("speed", 1.)]))
        .unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(saved).unwrap();
    engine
        .advance(11, controller::input(&[("speed", 1.)]))
        .unwrap();
    assert_eq!(expected, engine.snapshot().unwrap());
}
