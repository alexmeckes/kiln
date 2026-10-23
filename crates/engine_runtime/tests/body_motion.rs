#[path = "../examples/support/body_motion.rs"]
mod fixture;
use engine_core::body_motion_settings::BodyMotionSettings;
use engine_core::{Checkpoint, Engine};
use serde_json::json;
#[test]
fn motion_settings_and_exact_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
fn resign(cp: &mut Checkpoint) {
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
}
fn malformed<const D: u8>() {
    let source = fixture::scene(BodyMotionSettings::<D>::default());
    for (field, value) in [
        ("linear_damping", json!(-1)),
        ("angular_damping", json!(1001)),
        ("ccd_enabled", json!("yes")),
        ("unknown", json!(true)),
    ] {
        let mut bad = source.clone();
        bad.entities
            .get_mut(fixture::BODY)
            .unwrap()
            .components
            .get_mut(fixture::name::<D>())
            .unwrap()[field] = value;
        assert!(
            fixture::builder::<D>().unwrap().build(bad, 1).is_err(),
            "{field}"
        );
    }
    let mut fixed = source.clone();
    let body = if D == 2 {
        engine_physics2d::RIGID_BODY2D
    } else {
        engine_physics::RIGID_BODY
    };
    fixed
        .entities
        .get_mut(fixture::BODY)
        .unwrap()
        .components
        .get_mut(body)
        .unwrap()["kind"] = json!("fixed");
    assert!(fixture::builder::<D>().unwrap().build(fixed, 1).is_err());
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let saved = e.checkpoint().unwrap();
    for (field, value) in [
        ("linear_damping", json!(2)),
        ("angular_damping", json!(2)),
        ("can_sleep", json!(false)),
        ("ccd_enabled", json!(false)),
        ("lock_translation", json!([true, false, false])),
    ] {
        let mut bad = saved.clone();
        bad.scene
            .entities
            .get_mut(fixture::BODY)
            .unwrap()
            .components
            .get_mut(fixture::name::<D>())
            .unwrap()[field] = value.clone();
        let state = if D == 2 {
            "engine.physics2d.state@1"
        } else {
            "engine.physics.state@1"
        };
        bad.resources.get_mut(state).unwrap()["links"][fixture::BODY]["motion_settings"][field] =
            value;
        resign(&mut bad);
        let error = match fixture::builder::<D>()
            .unwrap()
            .restore_checkpoint(source.clone(), bad)
        {
            Ok(_) => panic!("Forged {field} accepted"),
            Err(e) => e,
        };
        assert!(
            error.contains("Body motion settings disagree"),
            "{field}: {error}"
        );
    }
    // Legacy scenes and explicit default settings share identical solver bytes.
    let mut legacy = source.clone();
    legacy
        .entities
        .get_mut(fixture::BODY)
        .unwrap()
        .components
        .remove(fixture::name::<D>());
    let other = fixture::builder::<D>().unwrap().build(legacy, 1).unwrap();
    let backend = |e: &Engine| -> serde_json::Value {
        let state = if D == 2 {
            "engine.physics2d.state@1"
        } else {
            "engine.physics.state@1"
        };
        e.checkpoint().unwrap().resources[state]["world"].clone()
    };
    assert_ne!(backend(&e), serde_json::Value::Null);
    assert_eq!(backend(&e), backend(&other));
}
#[test]
fn reject_invalid_authored_and_forged_backend_settings() {
    malformed::<2>();
    malformed::<3>();
}
#[test]
fn planar_axes_are_explicit_and_defaults_preserved() {
    let empty: BodyMotionSettings<2> = serde_json::from_value(json!({})).unwrap();
    assert_eq!(empty, BodyMotionSettings::default());
    for s in [
        BodyMotionSettings::<2> {
            lock_translation: [false, false, true],
            ..Default::default()
        },
        BodyMotionSettings::<2> {
            lock_rotation: [true, false, false],
            ..Default::default()
        },
    ] {
        assert!(s.validate().is_err());
    }
    assert!(
        BodyMotionSettings::<3> {
            linear_damping: f32::NAN,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        BodyMotionSettings::<3> {
            angular_damping: f32::INFINITY,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}
