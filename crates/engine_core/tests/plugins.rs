#[path = "../examples/support/motion.rs"]
mod motion;
use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

fn empty() -> Scene {
    Scene {
        schema_version: 1,
        id: "f0000000-0000-4000-8000-000000000001".into(),
        label: "Generic world".into(),
        entities: BTreeMap::new(),
    }
}

#[test]
fn typed_lookup_survives_rejected_aliases_first_insertion_removal_and_restore() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    assert!(
        builder
            .register_component::<motion::Velocity>("wrong.alias@1", json!({}), |_| Ok(()))
            .is_err()
    );
    assert!(
        builder
            .register_resource(
                "wrong.stats@1",
                motion::MotionStats {
                    steps: 99,
                    total_x: 0.
                },
                |_| Ok(()),
            )
            .is_err()
    );
    let id = "f0000000-0000-4000-8000-000000000002";
    let mut scene = empty();
    scene.entities.insert(
        id.into(),
        EntityDef {
            label: "Initially dormant component".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform::default()),
            )]),
        },
    );
    let original = builder.clone().build(scene, 7).unwrap();
    assert!(original.world().get::<motion::Velocity>(id).is_none());
    assert_eq!(
        original
            .world()
            .resource::<motion::MotionStats>()
            .unwrap()
            .steps,
        0
    );
    let mut admitted = original
        .edited_candidate(|world| {
            assert!(world.get_mut::<motion::Velocity>(id).is_none());
            world.insert(
                id,
                motion::Velocity {
                    per_second: [2., 0., 0.],
                },
            )?;
            world.get_mut::<motion::Velocity>(id).unwrap().per_second[0] = 3.;
            // Failed insertion must still use the original validator and keep state.
            assert!(
                world
                    .insert(
                        id,
                        motion::Velocity {
                            per_second: [1000., 0., 0.]
                        }
                    )
                    .is_err()
            );
            assert_eq!(world.get::<motion::Velocity>(id).unwrap().per_second[0], 3.);
            world.resource_mut::<motion::MotionStats>().unwrap().total_x = 5.;
            Ok(())
        })
        .unwrap();
    let checkpoint = admitted.checkpoint().unwrap();
    let expected = admitted.snapshot().unwrap();
    admitted = admitted
        .edited_candidate(|world| {
            assert!(world.remove_component::<motion::Velocity>(id)?);
            assert!(world.get::<motion::Velocity>(id).is_none());
            assert!(world.get_mut::<motion::Velocity>(id).is_none());
            Ok(())
        })
        .unwrap();
    admitted.restore(checkpoint).unwrap();
    assert_eq!(admitted.snapshot().unwrap(), expected);
    assert!(original.world().get::<motion::Velocity>(id).is_none());
}
#[test]
fn independent_typed_plugin_orders_systems_and_checkpoints_all_state() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut engine = builder.build(scene, 7).unwrap();
    let names: Vec<_> = engine.catalog()["systems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["z_motion.integrate", "a_motion.measure"]);
    engine.advance(60, InputState::default()).unwrap();
    let cp = engine.checkpoint().unwrap();
    engine.advance(60, InputState::default()).unwrap();
    let expected = engine.snapshot().unwrap();
    let stats = engine.world().resource::<motion::MotionStats>().unwrap();
    assert_eq!(stats.steps, 120);
    assert!((stats.total_x - 4.).abs() < 0.0001);
    engine.restore(cp).unwrap();
    engine.advance(60, InputState::default()).unwrap();
    assert_eq!(expected, engine.snapshot().unwrap());
    assert!(engine.catalog()["components"]["demo.velocity@1"]["fields"].is_object());
}
#[test]
fn custom_validation_rejects_unknown_fields_and_bad_values() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let mut scene = motion::scene(&builder).unwrap();
    let value = scene
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut("demo.velocity@1")
        .unwrap();
    value["per_second"] = json!([1000, 0, 0]);
    assert!(
        !scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    let value = scene
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut("demo.velocity@1")
        .unwrap();
    value["per_second"] = json!([1, 0, 0]);
    value["invented"] = json!(true);
    assert!(
        !scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
}
fn noop(_: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    Ok(())
}
#[test]
fn scheduler_rejects_cycles_and_missing_dependencies() {
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("a").after("b"), noop)
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("b").after("a"), noop)
        .unwrap();
    assert!(builder.build(empty(), 0).is_err());
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("a").after("missing"), noop)
        .unwrap();
    assert!(builder.build(empty(), 0).is_err());
}
fn spawn_tree(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let entity = |label: &str, parent: Option<&str>, x: f32| EntityDef {
        label: label.into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!({"translation":[x,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
        )]),
    };
    let parent = "f0000000-0000-4000-8000-000000000002";
    let child = "f0000000-0000-4000-8000-000000000003";
    world.spawn(parent, entity("Parent", None, 3.))?;
    world.spawn(child, entity("Child", Some(parent), 2.))?;
    assert_eq!(world.world_transform(child)?.translation[0], 5.);
    assert!(world.set_parent(parent, Some(child)).is_err());
    world.set_parent(child, None)?;
    assert_eq!(world.world_transform(child)?.translation[0], 2.);
    world.set_parent(child, Some(parent))?;
    assert_eq!(
        world.despawn(parent)?,
        vec![parent.to_owned(), child.to_owned()]
    );
    Ok(())
}
#[test]
fn generic_entity_lifecycle_and_hierarchy_need_no_game() {
    let mut builder = EngineBuilder::new();
    builder
        .add_startup_system(SystemDescriptor::new("spawn_tree"), spawn_tree)
        .unwrap();
    let engine = builder.build(empty(), 0).unwrap();
    assert!(engine.presentation().is_empty());
    assert!(engine.checkpoint().is_ok());
}
#[test]
fn corrupt_checkpoint_does_not_change_existing_world() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut engine = builder.build(scene, 3).unwrap();
    let before = engine.snapshot().unwrap();
    let mut cp = engine.checkpoint().unwrap();
    cp.tick += 1;
    assert!(engine.restore(cp).is_err());
    assert_eq!(before, engine.snapshot().unwrap());
}
fn bad_system(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<Transform>() {
        world.get_mut::<Transform>(&id).unwrap().translation[0] = f32::NAN;
    }
    Err("Deliberate plugin failure".into())
}
#[test]
fn failed_system_quarantines_world_until_checkpoint_restore() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("failure").after("a_motion.measure"),
            bad_system,
        )
        .unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    let cp = engine.checkpoint().unwrap();
    assert!(engine.step(InputState::default()).is_err());
    assert!(
        engine
            .step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
    assert!(engine.checkpoint().is_err());
    assert!(engine.live_checkpoint().is_err());
    engine.restore(cp).unwrap();
    assert!(engine.checkpoint().is_ok());
}

#[test]
fn failed_plugin_registration_is_atomic() {
    struct Broken;
    impl engine_core::Plugin for Broken {
        fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
            builder.add_plugin(motion::MotionPlugin)?;
            Err("Dependency failed".into())
        }
    }
    let mut builder = EngineBuilder::new();
    let before = builder.catalog();
    assert!(builder.add_plugin(Broken).is_err());
    assert_eq!(builder.catalog(), before);
    builder.add_plugin(motion::MotionPlugin).unwrap();
}

#[test]
fn composed_matrix_preserves_hierarchy_shear() {
    let mut scene = empty();
    let parent = "f0000000-0000-4000-8000-000000000002";
    let child = "f0000000-0000-4000-8000-000000000003";
    let parent_transform = Transform {
        scale: [2., 1., 1.],
        ..Default::default()
    };
    let child_transform = Transform {
        rotation: glam::Quat::from_rotation_z(0.7).to_array(),
        ..Default::default()
    };
    for (id, parent_id, transform) in [
        (parent, None, &parent_transform),
        (child, Some(parent.to_owned()), &child_transform),
    ] {
        scene.entities.insert(
            id.into(),
            EntityDef {
                label: id.into(),
                parent: parent_id,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(transform).unwrap(),
                )]),
            },
        );
    }
    let engine = EngineBuilder::new().build(scene, 0).unwrap();
    let expected = glam::Mat4::from_scale(glam::Vec3::from_array(parent_transform.scale))
        * glam::Mat4::from_quat(glam::Quat::from_array(child_transform.rotation));
    let actual = engine
        .presentation()
        .into_iter()
        .find(|e| e.id == child)
        .unwrap()
        .world_matrix
        .unwrap();
    assert_eq!(actual, expected.to_cols_array_2d());
}

#[test]
fn logical_actions_are_discoverable_and_checked_before_mutation() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut engine = builder.build(scene, 0).unwrap();
    let before = engine.snapshot().unwrap();
    assert_eq!(engine.catalog()["actions"]["motion.boost"]["minimum"], 0.);
    assert!(
        engine
            .step(InputState {
                actions: BTreeMap::from([("typo".into(), 1.)]),
                messages: Vec::new(),
            })
            .is_err()
    );
    assert_eq!(before, engine.snapshot().unwrap());
    engine
        .advance(
            60,
            InputState {
                actions: BTreeMap::from([("motion.boost".into(), 1.)]),
                messages: Vec::new(),
            },
        )
        .unwrap();
    assert!(
        (engine
            .world()
            .resource::<motion::MotionStats>()
            .unwrap()
            .total_x
            - 4.)
            .abs()
            < 0.0001
    );
}

#[test]
fn numeric_u64_resources_cannot_silently_lose_browser_precision() {
    let mut builder = EngineBuilder::new();
    assert!(
        builder
            .register_resource("demo.large@1", u64::MAX, |_| Ok(()))
            .err()
            .unwrap()
            .contains("safe range")
    );
}

#[test]
fn semantic_hash_survives_json_numeric_spelling_without_rounding() {
    let floating: serde_json::Value =
        serde_json::from_str(r#"{"n":1.0,"zero":-0.0,"a":[2.0,0.125]}"#).unwrap();
    let javascript: serde_json::Value =
        serde_json::from_str(r#"{"a":[2,0.125],"zero":0,"n":1}"#).unwrap();
    assert_eq!(
        engine_core::canonical_hash(&floating).unwrap(),
        engine_core::canonical_hash(&javascript).unwrap()
    );
    let value = 0.1_f64;
    let adjacent = f64::from_bits(value.to_bits() + 1);
    assert_ne!(
        engine_core::canonical_hash(&value).unwrap(),
        engine_core::canonical_hash(&adjacent).unwrap()
    );
    assert_ne!(
        engine_core::canonical_hash(&json!({"n":1})).unwrap(),
        engine_core::canonical_hash(&json!({"n":"1"})).unwrap()
    );
    assert!(engine_core::canonical_hash(&u64::MAX).is_err());
    // JS may spell a large integral f64 as an integer token. Both forms reject.
    assert!(engine_core::canonical_hash(&9_007_199_254_740_992.0_f64).is_err());
}

#[test]
fn checkpoint_accepts_javascript_integer_and_zero_normalization() {
    fn javascript_numbers(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Array(values) => values.iter_mut().for_each(javascript_numbers),
            serde_json::Value::Object(values) => values.values_mut().for_each(javascript_numbers),
            serde_json::Value::Number(number) => {
                let v = number.as_f64().unwrap();
                if v.fract() == 0. && v.abs() <= 9_007_199_254_740_991. {
                    *number = serde_json::Number::from(v as i64);
                }
            }
            _ => {}
        }
    }
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let mut scene = motion::scene(&builder).unwrap();
    scene
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"][0] = json!(-0.0);
    let mut engine = builder.build(scene, 7).unwrap();
    let mut checkpoint = serde_json::to_value(engine.checkpoint().unwrap()).unwrap();
    javascript_numbers(&mut checkpoint);
    engine.advance(60, InputState::default()).unwrap();
    let expected = engine.snapshot().unwrap();
    engine
        .restore(serde_json::from_value(checkpoint).unwrap())
        .unwrap();
    engine.advance(60, InputState::default()).unwrap();
    assert_eq!(expected, engine.snapshot().unwrap());
}

#[test]
fn optional_tick_systems_follow_registration_and_preview_lifetime() {
    let mut builder = EngineBuilder::new();
    let stage_name = "optional.prepare";
    builder
        .add_startup_system(SystemDescriptor::new(stage_name), |_, _| Ok(()))
        .unwrap();
    builder
        .add_reconcile_system(SystemDescriptor::new(stage_name), |_, _| Ok(()))
        .unwrap();
    assert!(!builder.has_tick_system(stage_name));

    builder
        .add_system(SystemDescriptor::new("optional.tick"), |_, _| Ok(()))
        .unwrap();
    builder
        .add_checked_system(SystemDescriptor::new("optional.checked"), |_, _| Ok(()))
        .unwrap();
    for name in ["optional.tick", "optional.checked"] {
        assert!(builder.has_tick_system(name));
        assert!(!builder.clone().for_preview().has_tick_system(name));
        assert!(
            builder
                .add_system(SystemDescriptor::new(name), |_, _| Ok(()))
                .is_err()
        );
    }
}
