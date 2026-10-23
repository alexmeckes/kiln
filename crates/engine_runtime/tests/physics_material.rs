#[allow(dead_code)]
#[path = "../examples/support/physics_material.rs"]
mod fixture;
use engine_core::physics_material::{MaterialCombineRule as Rule, PhysicsMaterial};
use engine_core::{Checkpoint, EntityBatch, Transform};
use serde_json::json;

#[test]
fn sliding_bouncing_edits_sleep_and_exact_continuation() {
    fixture::run().unwrap();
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
fn admission<const D: u8>() {
    let mut source = fixture::scene::<D>();
    source
        .entities
        .get_mut(fixture::BOX)
        .unwrap()
        .components
        .insert(
            fixture::name::<D>().into(),
            json!(fixture::material::<D>(0.3, 0.8, Rule::Multiply)),
        );
    let engine = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    let before = engine.checkpoint().unwrap();
    for value in [
        json!({"friction":-1}),
        json!({"friction":10.1}),
        json!({"restitution":1.01}),
        json!({"restitution":-0.1}),
        json!({"friction_combine":"unknown"}),
        json!({"unknown":true}),
    ] {
        let mut bad = source.clone();
        bad.entities
            .get_mut(fixture::BOX)
            .unwrap()
            .components
            .insert(fixture::name::<D>().into(), value);
        assert!(fixture::builder::<D>().unwrap().build(bad, 7).is_err());
    }
    assert!(
        engine
            .edited_candidate(|w| w.insert(
                fixture::BOX,
                PhysicsMaterial::<D> {
                    friction: Some(f32::NAN),
                    ..Default::default()
                }
            ))
            .is_err()
    );
    assert_eq!(before, engine.checkpoint().unwrap());
    for component in [
        if D == 2 {
            engine_physics2d::RIGID_BODY2D
        } else {
            engine_physics::RIGID_BODY
        },
        if D == 2 {
            engine_physics2d::COLLIDER2D
        } else {
            engine_physics::COLLIDER
        },
    ] {
        let mut bad = source.clone();
        bad.entities
            .get_mut(fixture::BOX)
            .unwrap()
            .components
            .remove(component);
        assert!(fixture::builder::<D>().unwrap().build(bad, 7).is_err());
    }
    for (field, changed) in [
        ("friction", json!(0.4)),
        ("restitution", json!(0.2)),
        ("friction_combine", json!("max")),
        ("restitution_combine", json!("min")),
    ] {
        let mut bad = before.clone();
        bad.scene
            .entities
            .get_mut(fixture::BOX)
            .unwrap()
            .components
            .get_mut(fixture::name::<D>())
            .unwrap()[field] = changed.clone();
        bad.resources.get_mut(fixture::state_name::<D>()).unwrap()["links"][fixture::BOX]["physics_material"]
            [field] = changed;
        resign(&mut bad);
        assert!(
            fixture::builder::<D>()
                .unwrap()
                .restore_checkpoint(source.clone(), bad)
                .is_err(),
            "Forged {field}"
        );
    }
}
#[test]
fn reject_invalid_membership_values_and_forged_materials() {
    admission::<2>();
    admission::<3>();
}
fn lifecycle<const D: u8>() {
    let source = fixture::scene::<D>();
    let mut engine = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    engine = engine
        .edited_candidate(|w| {
            w.insert(
                fixture::FLOOR,
                fixture::material::<D>(0.25, 0.75, Rule::Max),
            )
        })
        .unwrap();
    engine.set_player_paused(true).unwrap();
    fixture::advance::<D>(&mut engine, &source, 2).unwrap();
    engine = engine
        .edited_candidate(|w| {
            w.set_entity_active(fixture::FLOOR, false)?;
            w.insert(fixture::FLOOR, fixture::material::<D>(0.4, 0.6, Rule::Min))
        })
        .unwrap();
    assert!(
        !fixture::sample::<D>(&engine, fixture::FLOOR)
            .unwrap()
            .enabled
    );
    fixture::advance::<D>(&mut engine, &source, 2).unwrap();
    engine = engine
        .edited_candidate(|w| {
            w.set_entity_active(fixture::FLOOR, true)?;
            let mut transform = w.get::<Transform>(fixture::FLOOR).unwrap().clone();
            transform.scale[0] = 30.;
            w.insert(fixture::FLOOR, transform)
        })
        .unwrap();
    let sample = fixture::sample::<D>(&engine, fixture::FLOOR).unwrap();
    assert!(sample.enabled);
    assert_eq!(sample.friction, 0.4);
    assert_eq!(sample.restitution_combine, Rule::Min);
    fixture::advance::<D>(&mut engine, &source, 2).unwrap();
    engine.set_player_paused(false).unwrap();
    fixture::advance::<D>(&mut engine, &source, 2).unwrap();
    let old = sample.target;
    engine = engine
        .edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [fixture::FLOOR.into()].into(),
                ..Default::default()
            })?;
            w.spawn(fixture::FLOOR, source.entities[fixture::FLOOR].clone())
        })
        .unwrap();
    let fresh = fixture::sample::<D>(&engine, fixture::FLOOR).unwrap();
    assert_ne!(fresh.target, old);
    assert_eq!(fresh.friction, 0.6);
    assert_eq!(fresh.friction_combine, Rule::Average);
    fixture::advance::<D>(&mut engine, &source, 2).unwrap();
}
#[test]
fn paused_inactive_rebuilt_and_replaced_materials_restore() {
    lifecycle::<2>();
    lifecycle::<3>();
}
fn fallback<const D: u8>() {
    let source = fixture::scene::<D>();
    let mut engine = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    fixture::advance::<D>(&mut engine, &source, 240).unwrap();
    let handles = engine.checkpoint().unwrap().resources[fixture::state_name::<D>()]["links"]
        [fixture::BOX]["body"]
        .clone();
    // Legacy-only edits are now in place too.
    engine = engine
        .edited_candidate(|w| fixture::legacy::<D>(w, fixture::BOX, 0.9, 0.7))
        .unwrap();
    assert_eq!(
        handles,
        engine.checkpoint().unwrap().resources[fixture::state_name::<D>()]["links"][fixture::BOX]["body"]
    );
    engine = engine
        .edited_candidate(|w| {
            w.insert(
                fixture::BOX,
                PhysicsMaterial::<D> {
                    friction: Some(0.1),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let sample = fixture::sample::<D>(&engine, fixture::BOX).unwrap();
    assert_eq!(sample.friction, 0.1);
    assert_eq!(sample.restitution, 0.7);
    fixture::advance::<D>(&mut engine, &source, 240).unwrap();
    let bytes = engine.checkpoint().unwrap().resources[fixture::state_name::<D>()]["world"].clone();
    engine = engine
        .edited_candidate(|w| fixture::legacy::<D>(w, fixture::BOX, 0.5, 0.7))
        .unwrap();
    assert_eq!(
        bytes,
        engine.checkpoint().unwrap().resources[fixture::state_name::<D>()]["world"]
    );
    fixture::advance::<D>(&mut engine, &source, 2).unwrap();
}
#[test]
fn independent_fallback_and_masked_legacy_edits_preserve_solver() {
    fallback::<2>();
    fallback::<3>();
}

fn body_kinds<const D: u8>() {
    for kind in ["dynamic", "fixed", "kinematic"] {
        for sensor in [false, true] {
            let mut source = fixture::scene::<D>();
            let components = &mut source.entities.get_mut(fixture::BOX).unwrap().components;
            let (body, collider, motion) = if D == 2 {
                (
                    engine_physics2d::RIGID_BODY2D,
                    engine_physics2d::COLLIDER2D,
                    engine_physics2d::BODY_MOTION_SETTINGS,
                )
            } else {
                (
                    engine_physics::RIGID_BODY,
                    engine_physics::COLLIDER,
                    engine_physics::BODY_MOTION_SETTINGS,
                )
            };
            components.get_mut(body).unwrap()["kind"] = json!(kind);
            components.get_mut(collider).unwrap()["sensor"] = json!(sensor);
            components.remove(motion);
            components.insert(
                fixture::name::<D>().into(),
                json!(fixture::material::<D>(0.4, 0.9, Rule::Max)),
            );
            let mut engine = fixture::builder::<D>()
                .unwrap()
                .build(source.clone(), 7)
                .unwrap();
            assert_eq!(
                fixture::sample::<D>(&engine, fixture::BOX)
                    .unwrap()
                    .friction,
                0.4
            );
            fixture::advance::<D>(&mut engine, &source, 2).unwrap();
        }
    }
}
#[test]
fn materials_admit_fixed_kinematic_dynamic_and_sensor_colliders() {
    body_kinds::<2>();
    body_kinds::<3>();
}

#[test]
fn planar_sensor_rebuild_discards_only_replaced_backend_pairs() {
    let mut source = fixture::scene::<2>();
    source
        .entities
        .get_mut(fixture::FLOOR)
        .unwrap()
        .components
        .get_mut(engine_physics2d::COLLIDER2D)
        .unwrap()["sensor"] = json!(true);
    source
        .entities
        .get_mut(fixture::BOX)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 0., 0.]);
    let mut engine = fixture::builder::<2>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    fixture::advance::<2>(&mut engine, &source, 1).unwrap();
    assert_eq!(
        engine.checkpoint().unwrap().resources[fixture::state_name::<2>()]["sensors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    engine = engine
        .edited_candidate(|world| {
            let mut transform = world.get::<Transform>(fixture::FLOOR).unwrap().clone();
            transform.scale[0] = 30.;
            world.insert(fixture::FLOOR, transform)
        })
        .unwrap();
    assert!(
        engine.checkpoint().unwrap().resources[fixture::state_name::<2>()]["sensors"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    fixture::advance::<2>(&mut engine, &source, 1).unwrap();
    assert_eq!(
        engine.checkpoint().unwrap().resources[fixture::state_name::<2>()]["sensors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
