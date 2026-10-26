#[path = "../examples/support/body_mass_properties.rs"]
mod fixture;
#[test]
fn mass_distribution_and_exact_continuation() {
    fixture::run().unwrap();
}
use engine_core::body_mass_properties::{BodyInertia, BodyMassProperties};
use engine_core::{Checkpoint, InputState};
use serde_json::json;
fn resign(c: &mut Checkpoint) {
    c.checksum = engine_core::canonical_hash(&(
        c.format,
        &c.engine,
        &c.catalog_hash,
        &c.scene_revision,
        c.tick,
        c.seed,
        &c.scene,
        &c.resources,
        &c.events,
    ))
    .unwrap();
}
fn admission<const D: u8>() {
    let mut source = fixture::scene::<D>();
    source
        .entities
        .get_mut(fixture::LIGHT)
        .unwrap()
        .components
        .insert(
            fixture::name::<D>().into(),
            json!(fixture::custom::<D>([1., 0., 0.], 2.)),
        );
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    let cp = e.checkpoint().unwrap();
    for value in [
        json!({"center_of_mass":[1001,0,0]}),
        json!({"inertia":{"principal":[0,0,0]}}),
        json!({"inertia":{"principal":[1,1,1],"rotation":[0,0,0,0]}}),
        json!({"unknown":true}),
        json!({"inertia":{"principal":[1,1,3]}}),
        json!({"inertia":{"principal":[0.000001,1,1000000000000.0]}}),
    ] {
        let mut bad = source.clone();
        bad.entities
            .get_mut(fixture::LIGHT)
            .unwrap()
            .components
            .insert(fixture::name::<D>().into(), value);
        assert!(fixture::builder::<D>().unwrap().build(bad, 7).is_err());
    }
    if D == 2 {
        let mut bad = source.clone();
        bad.entities
            .get_mut(fixture::LIGHT)
            .unwrap()
            .components
            .insert(
                fixture::name::<D>().into(),
                json!({"center_of_mass":[0,0,1]}),
            );
        assert!(fixture::builder::<D>().unwrap().build(bad, 7).is_err());
    }
    let state = if D == 2 {
        "engine.physics2d.state@1"
    } else {
        "engine.physics.state@1"
    };
    for field in ["center_of_mass", "inertia"] {
        let mut bad = cp.clone();
        let changed = if field == "center_of_mass" {
            json!([2., 0., 0.])
        } else {
            json!(fixture::custom::<D>([1., 0., 0.], 4.).inertia.unwrap())
        };
        // Forge authored and cached values together; immutable solver bytes must still disagree.
        bad.scene
            .entities
            .get_mut(fixture::LIGHT)
            .unwrap()
            .components
            .get_mut(fixture::name::<D>())
            .unwrap()[field] = changed.clone();
        bad.resources.get_mut(state).unwrap()["links"][fixture::LIGHT]["mass_properties"][field] =
            changed;
        resign(&mut bad);
        assert!(
            fixture::builder::<D>()
                .unwrap()
                .restore_checkpoint(source.clone(), bad)
                .is_err(),
            "Forged {field}"
        );
    }
    let mut unsupported = source.clone();
    let body = if D == 2 {
        engine_physics2d::RIGID_BODY2D
    } else {
        engine_physics::RIGID_BODY
    };
    unsupported
        .entities
        .get_mut(fixture::LIGHT)
        .unwrap()
        .components
        .get_mut(body)
        .unwrap()["kind"] = json!("kinematic");
    assert!(
        fixture::builder::<D>()
            .unwrap()
            .build(unsupported, 7)
            .is_err()
    );
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| w.insert(
            fixture::LIGHT,
            BodyMassProperties::<D> {
                center_of_mass: Some([f32::NAN, 0., 0.]),
                inertia: None
            }
        ))
        .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
}
#[test]
fn reject_invalid_settings_authority_and_forged_saved_properties() {
    admission::<2>();
    admission::<3>();
}
#[test]
fn immediate_and_queued_planar_point_impulses_use_the_same_distribution() {
    let mut source = fixture::scene::<2>();
    source
        .entities
        .get_mut(fixture::LIGHT)
        .unwrap()
        .components
        .insert(
            fixture::name::<2>().into(),
            json!(fixture::custom::<2>([1., 0., 0.], 2.)),
        );
    let mut immediate = fixture::builder::<2>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    let mut queued = fixture::builder::<2>().unwrap().build(source, 7).unwrap();
    immediate = immediate
        .edited_candidate(|w| {
            engine_physics2d::apply_impulse_at_point(w, fixture::LIGHT, [0., 2.], [0., 0.])
        })
        .unwrap();
    queued = queued
        .edited_candidate(|w| {
            let pin = w.entity_lifetime(fixture::LIGHT).unwrap();
            engine_physics2d::queue_body_command(
                w,
                &pin,
                engine_core::body_controls::BodyCommand::Impulse {
                    impulse: [0., 2., 0.],
                    point: Some([0.; 3]),
                },
            )?;
            Ok(())
        })
        .unwrap();
    immediate.step(InputState::default()).unwrap();
    queued.step(InputState::default()).unwrap();
    let m = engine_physics2d::body_motion(immediate.world(), fixture::LIGHT).unwrap();
    assert_eq!(
        m,
        engine_physics2d::body_motion(queued.world(), fixture::LIGHT).unwrap()
    );
    assert!((m.angular[2] + 1.).abs() < 0.002);
}
#[test]
fn inertia_bounds_and_tensor_validity_are_explicit() {
    for (principal, valid) in [
        ([1., 1., 2.], true),
        ([1., 1., 2.1], false),
        ([-1., 1., 1.], false),
        ([f32::INFINITY; 3], false),
        ([1e-6, 10., 10.], false),
    ] {
        let s = BodyMassProperties::<3> {
            center_of_mass: None,
            inertia: Some(BodyInertia {
                principal,
                rotation: [0., 0., 0., 1.],
            }),
        };
        assert_eq!(s.validate().is_ok(), valid);
    }
}
fn locked_and_default<const D: u8>() {
    let mut e = fixture::builder::<D>()
        .unwrap()
        .build(fixture::scene::<D>(), 7)
        .unwrap();
    let state = if D == 2 {
        "engine.physics2d.state@1"
    } else {
        "engine.physics.state@1"
    };
    let before = e.checkpoint().unwrap();
    e = e
        .edited_candidate(|w| w.insert(fixture::LIGHT, BodyMassProperties::<D>::default()))
        .unwrap();
    assert_eq!(
        before.resources[state]["world"],
        e.checkpoint().unwrap().resources[state]["world"]
    );
    e = e
        .edited_candidate(|w| {
            w.insert(fixture::LIGHT, fixture::custom::<D>([1., 0., 0.], 2.))?;
            w.insert(
                fixture::LIGHT,
                engine_core::body_motion_settings::BodyMotionSettings::<D> {
                    lock_rotation: [false, false, true],
                    ..Default::default()
                },
            )?;
            let pin = w.entity_lifetime(fixture::LIGHT).unwrap();
            let c = engine_core::body_controls::BodyCommand::Impulse {
                impulse: [0., 2., 0.],
                point: Some([0.; 3]),
            };
            if D == 2 {
                engine_physics2d::queue_body_command(w, &pin, c)?;
            } else {
                engine_physics::queue_body_command(w, &pin, c)?;
            }
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let m = if D == 2 {
        engine_physics2d::body_motion(e.world(), fixture::LIGHT)
    } else {
        engine_physics::body_motion(e.world(), fixture::LIGHT)
    }
    .unwrap();
    assert_eq!(m.angular, [0.; 3]);
    assert!((m.linear[1] - 2.).abs() < 0.002);
}
#[test]
fn automatic_defaults_preserve_solver_bytes_and_custom_inertia_respects_locks() {
    locked_and_default::<2>();
    locked_and_default::<3>();
}
fn parent_frame<const D: u8>() {
    let mut source = fixture::scene::<D>();
    let parent = "bd010000-0000-4000-8000-000000000009";
    source.entities.insert(parent.into(),serde_json::from_value(json!({"label":"Physical anchor","components":{"engine.transform3d@1":{"translation":[10.,0.,0.],"rotation":[0.,0.,std::f32::consts::FRAC_1_SQRT_2,std::f32::consts::FRAC_1_SQRT_2],"scale":[2.,2.,2.]}}})).unwrap());
    let body = source.entities.get_mut(fixture::LIGHT).unwrap();
    body.parent = Some(parent.into());
    body.components.insert(
        fixture::name::<D>().into(),
        json!(fixture::custom::<D>([1., 0., 0.], 2.)),
    );
    let mut e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    let sample = if D == 2 {
        engine_physics2d::body_mass_properties(e.world(), fixture::LIGHT)
    } else {
        engine_physics::body_mass_properties(e.world(), fixture::LIGHT)
    }
    .unwrap();
    assert_eq!(sample.center_of_mass, [1., 0., 0.]);
    assert!(
        (sample.world_center_of_mass[0] - 10.).abs() < 0.00001
            && (sample.world_center_of_mass[1] - 1.).abs() < 0.00001
    );
    let mut restored = fixture::builder::<D>()
        .unwrap()
        .restore_checkpoint(source, e.checkpoint().unwrap())
        .unwrap();
    e.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), e.checkpoint().unwrap());
}
#[test]
fn custom_center_uses_composed_pose_without_visual_scaling() {
    parent_frame::<2>();
    parent_frame::<3>();
}
