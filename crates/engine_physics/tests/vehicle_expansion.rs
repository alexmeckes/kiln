#[allow(dead_code)]
#[path = "../examples/support/vehicle_expansion.rs"]
mod fixture;
use engine_physics::*;
use serde_json::json;
#[test]
fn gears_clutch_neutral_and_reverse_apply_solver_torque() {
    let mut baseline = fixture::builder()
        .build(
            fixture::scene(fixture::source(VehicleDifferential::Open)),
            11,
        )
        .unwrap();
    baseline.advance(30, fixture::input(0., 1, 1., 0.)).unwrap();
    let passive_velocity = baseline
        .world()
        .get::<VehicleState>(fixture::CAR)
        .unwrap()
        .velocity;

    for (gear, clutch, sign) in [(1, 1., 1.), (-1, 1., -1.), (0, 1., 0.), (1, 0., 0.)] {
        let mut engine = fixture::builder()
            .build(
                fixture::scene(fixture::source(VehicleDifferential::Open)),
                11,
            )
            .unwrap();
        engine
            .advance(30, fixture::input(0.8, gear, clutch, 0.))
            .unwrap();
        let state = engine.world().get::<VehicleState>(fixture::CAR).unwrap();
        if sign == 0. {
            assert_eq!(state.velocity, passive_velocity);
            assert!(
                state
                    .drive
                    .as_ref()
                    .unwrap()
                    .torque
                    .iter()
                    .all(|v| *v == 0.)
            );
        } else {
            assert!(
                state.velocity[2] * sign > 0.2,
                "gear{gear} velocity{:?}",
                state.velocity
            );
        }
    }
}
#[test]
fn volume_wheels_detect_rail_missed_by_center_rays() {
    for (contact, expected) in [
        (WheelContact::Ray, false),
        (WheelContact::Sphere, true),
        (WheelContact::Cylinder { width: 0.4 }, true),
    ] {
        let mut source = fixture::source(VehicleDifferential::Open);
        for wheel in &mut source.wheels {
            wheel.connection[0] = 0.;
            wheel.contact = contact.clone();
        }
        let mut scene = fixture::scene(source);
        let ground = scene
            .entities
            .get_mut(fixture::FLOOR)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap();
        ground["translation"] = json!([0.15, 0., 0.]);
        ground["scale"] = json!([0.05, 0.1, 10.]);
        let mut engine = fixture::builder().build(scene, 11).unwrap();
        engine.step(fixture::input(0., 1, 1., 0.)).unwrap();
        let state = engine.world().get::<VehicleState>(fixture::CAR).unwrap();
        assert_eq!(
            state.wheels.iter().any(|w| w.hit.is_some()),
            expected,
            "{contact:?}"
        );
    }
}
#[test]
fn complete_differential_and_gear_continuation() {
    fixture::run().unwrap();
}
#[test]
fn angular_receipt_tampering_is_rejected_after_resigning() {
    let mut engine = fixture::builder()
        .build(
            fixture::scene(fixture::source(VehicleDifferential::Open)),
            11,
        )
        .unwrap();
    engine.advance(3, fixture::input(0.8, 1, 1., 0.)).unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    checkpoint
        .scene
        .entities
        .get_mut(fixture::CAR)
        .unwrap()
        .components
        .get_mut(VEHICLE_STATE)
        .unwrap()["wheels"][0]["dynamics"]["angular_velocity"] = json!(100.);
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
    assert!(
        engine
            .restored_candidate(checkpoint)
            .err()
            .unwrap()
            .contains("momentum")
    );
}

#[test]
fn differential_changes_real_unsupported_wheel_spin_and_gears_change_torque() {
    let mut spreads = Vec::new();
    for differential in [
        VehicleDifferential::Open,
        VehicleDifferential::LimitedSlip {
            coupling: 10.,
            max_torque: 30.,
        },
        VehicleDifferential::Locked,
    ] {
        let mut scene = fixture::scene(fixture::source(differential));
        scene
            .entities
            .get_mut(fixture::FLOOR)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([-50., -0.5, 0.]);
        let mut engine = fixture::builder().build(scene, 11).unwrap();
        engine.advance(12, fixture::input(0.8, 1, 1., 0.)).unwrap();
        let state = engine.world().get::<VehicleState>(fixture::CAR).unwrap();
        assert!(
            state.wheels.iter().any(|w| w.hit.is_none())
                && state.wheels.iter().any(|w| w.hit.is_some())
        );
        let speeds: Vec<_> = state
            .wheels
            .iter()
            .map(|w| w.dynamics.as_ref().unwrap().angular_velocity)
            .collect();
        spreads.push(
            speeds.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                - speeds.iter().copied().fold(f32::INFINITY, f32::min),
        );
    }
    assert!(spreads[0] > 1. && spreads[1] < spreads[0], "{spreads:?}");
    assert_eq!(spreads[2], 0.);
    let mut torques = Vec::new();
    for gear in [1, 2] {
        let mut engine = fixture::builder()
            .build(
                fixture::scene(fixture::source(VehicleDifferential::Open)),
                11,
            )
            .unwrap();
        engine.step(fixture::input(0.8, gear, 1., 0.)).unwrap();
        torques.push(
            engine
                .world()
                .get::<VehicleState>(fixture::CAR)
                .unwrap()
                .drive
                .as_ref()
                .unwrap()
                .torque[0],
        );
    }
    assert_eq!(torques[0], 2. * torques[1]);
}
#[test]
fn malformed_sources_and_unsupported_gear_fail_admission() {
    let mut source = fixture::source(VehicleDifferential::Open);
    source.engine_force = 100.;
    assert!(
        fixture::builder()
            .build(fixture::scene(source), 11)
            .is_err()
    );
    let mut source = fixture::source(VehicleDifferential::Open);
    source.drivetrain.as_mut().unwrap().forward_ratios.clear();
    assert!(
        fixture::builder()
            .build(fixture::scene(source), 11)
            .is_err()
    );
    let mut scene = fixture::scene(fixture::source(VehicleDifferential::Open));
    scene
        .entities
        .get_mut(fixture::CAR)
        .unwrap()
        .components
        .get_mut(VEHICLE_CONTROL)
        .unwrap()["gear"] = json!(8);
    assert!(fixture::builder().build(scene, 11).is_err());
}
