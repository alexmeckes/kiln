#[path = "../examples/support/physical_characters.rs"]
mod fixture;
use engine_core::{InputState, Transform};
use engine_physics::*;
use serde_json::json;
#[test]
fn solver_handoffs_recovery_and_complete_saves() {
    fixture::run().unwrap();
}
#[test]
fn rejects_open_ragdoll_and_conflicting_authorities() {
    let mut s = fixture::scene();
    s.entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .get_mut(RAGDOLL)
        .unwrap()["bones"][1]["body"] = json!(fixture::CAR);
    assert!(fixture::builder(false).build(s, 0).is_err());
    let mut s = fixture::scene();
    s.entities
        .get_mut(fixture::CAR)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap()["kind"] = json!("kinematic");
    assert!(fixture::builder(false).build(s, 0).is_err());
    let mut s = fixture::scene();
    s.entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .get_mut(RAGDOLL)
        .unwrap()["constraints"] = json!([]);
    assert!(fixture::builder(false).build(s, 0).is_err());
}
#[test]
fn airborne_wheels_do_not_apply_drive_and_brakes_stop_grounded_chassis() {
    let mut s = fixture::scene();
    s.entities
        .get_mut(fixture::CAR)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 20., 0.]);
    let mut e = fixture::builder(false).build(s, 0).unwrap();
    e.advance(15, fixture::input(&[("drive", 1.)])).unwrap();
    assert_eq!(
        e.world().get::<RigidBody>(fixture::CAR).unwrap().velocity[2],
        0.
    );
    assert!(
        e.world()
            .get::<VehicleState>(fixture::CAR)
            .unwrap()
            .wheels
            .iter()
            .all(|w| w.hit.is_none())
    );
    let mut e = fixture::builder(false).build(fixture::scene(), 0).unwrap();
    e.advance(60, fixture::input(&[("drive", 1.)])).unwrap();
    let speed = e.world().get::<RigidBody>(fixture::CAR).unwrap().velocity[2];
    assert!(speed > 1.);
    e.advance(90, fixture::input(&[("brake", 1.)])).unwrap();
    assert!(e.world().get::<RigidBody>(fixture::CAR).unwrap().velocity[2].abs() < speed * 0.2);
    assert!(
        e.world()
            .get::<Transform>(fixture::CAR)
            .unwrap()
            .translation[1]
            > 0.3
    );
}
#[test]
fn malformed_receipts_cannot_restore() {
    let mut e = fixture::builder(false).build(fixture::scene(), 0).unwrap();
    e.step(InputState::default()).unwrap();
    let mut cp = e.checkpoint().unwrap();
    cp.scene
        .entities
        .get_mut(fixture::CAR)
        .unwrap()
        .components
        .get_mut(VEHICLE_STATE)
        .unwrap()["velocity"] = json!([123., 0., 0.]);
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
    let error = e.restored_candidate(cp).err().unwrap();
    assert!(error.contains("Vehicle receipt"), "{error}");
}
#[test]
fn wheel_impulses_react_on_dynamic_ground_and_respect_masks() {
    let mut scene = fixture::scene();
    let body = scene
        .entities
        .get_mut(fixture::FLOOR)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap();
    body["kind"] = json!("dynamic");
    body["mass"] = json!(1000.);
    body["gravity_scale"] = json!(0.);
    let mut engine = fixture::builder(false).build(scene, 0).unwrap();
    engine.step(fixture::input(&[("drive", 1.)])).unwrap();
    let car = engine.world().get::<RigidBody>(fixture::CAR).unwrap();
    let floor = engine.world().get::<RigidBody>(fixture::FLOOR).unwrap();
    assert!(car.velocity[2] > 0. && floor.velocity[2] < 0.);
    assert!((car.mass * car.velocity[2] + floor.mass * floor.velocity[2]).abs() < 0.001);
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::CAR)
        .unwrap()
        .components
        .get_mut(VEHICLE)
        .unwrap()["groups"]["filter"] = json!(0);
    let mut engine = fixture::builder(false).build(scene, 0).unwrap();
    engine.step(fixture::input(&[("drive", 1.)])).unwrap();
    assert!(
        engine
            .world()
            .get::<VehicleState>(fixture::CAR)
            .unwrap()
            .wheels
            .iter()
            .all(|wheel| wheel.hit.is_none())
    );
}
#[test]
fn resigned_physical_pose_and_pending_request_corruption_are_rejected() {
    let mut e = fixture::builder(false).build(fixture::scene(), 0).unwrap();
    e.step(fixture::input(&[("fall", 1.)])).unwrap();
    e.advance(12, InputState::default()).unwrap();
    for pending in [false, true] {
        let mut cp = e.checkpoint().unwrap();
        if pending {
            cp.scene
                .entities
                .get_mut(fixture::RIG_ID)
                .unwrap()
                .components
                .get_mut(RAGDOLL_STATE)
                .unwrap()["pending"] =
                json!({"kind":"recover","clip":"not_a_clip","fade_ticks":10});
        } else {
            cp.scene
                .entities
                .get_mut(fixture::HIP)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["translation"][0] = json!(123.);
            cp.scene
                .entities
                .get_mut(fixture::RIG_ID)
                .unwrap()
                .components
                .get_mut(RAGDOLL_STATE)
                .unwrap()["pose"][fixture::HIP]["translation"][0] = json!(123.);
        }
        cp.checksum = engine_core::canonical_hash(&(
            cp.format,
            &cp.engine,
            &cp.catalog_hash,
            &cp.scene_revision,
            cp.tick,
            cp.seed,
            &cp.scene,
            &cp.resources,
            &cp.events,
        ))
        .unwrap();
        let error = e.restored_candidate(cp).err().unwrap();
        assert!(
            error.contains("Ragdoll joint") || error.contains("recovery clip"),
            "{error}"
        );
    }
}
#[test]
fn rejects_external_pose_modifier_before_running_ragdoll() {
    let mut scene = fixture::scene();
    scene.entities.get_mut(fixture::JOINT_ID).unwrap().components.insert(engine_features::JOINT_CONSTRAINT.into(),json!({"rig":fixture::RIG_ID,"joint":fixture::HIP,"kind":{"kind":"rotation_limit","minimum":[-1.,-1.,-1.],"maximum":[1.,1.,1.]}}));
    let error = fixture::builder(false).build(scene, 0).err().unwrap();
    assert!(error.contains("external pose modifier"), "{error}");
}
