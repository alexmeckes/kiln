//! Projection must follow live archetypes without caching values or validation.
use engine_core::{Component, EngineBuilder, EntityBatch, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::json;
use std::collections::BTreeMap;

const A: &str = "bc000000-0000-4000-8000-000000000001";
const B: &str = "bc000000-0000-4000-8000-000000000002";

#[derive(Component, Default, Clone, Serialize, Deserialize)]
struct Required {
    value: u32,
}

#[derive(Component, Clone, Serialize, Deserialize)]
#[require(Required)]
struct Owner {
    value: u32,
}

#[derive(Component, Clone, Serialize, Deserialize)]
#[component(storage = "SparseSet")]
struct Sparse {
    value: u32,
}

fn definition() -> EntityDef {
    EntityDef {
        label: "Probe".into(),
        parent: None,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "bc000000-0000-4000-8000-000000000000".into(),
        label: "Projection".into(),
        entities: BTreeMap::from([(A.into(), definition()), (B.into(), definition())]),
    }
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Required>("test.required@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<Owner>("test.owner@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<Sparse>("test.sparse@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
}

#[test]
fn projection_tracks_insert_remove_required_sparse_and_replaced_ecs_storage() {
    thread_local! {
        static OBSERVED: std::cell::RefCell<Option<Scene>> = const { std::cell::RefCell::new(None) };
    }
    fn assert_validation_projection_matches_scene(
        world: &engine_core::EngineWorld,
    ) -> Result<(), String> {
        world.validate()?;
        let current = world.scene()?;
        for (id, entity) in &current.entities {
            for name in [
                "engine.transform3d@1",
                "test.sparse@1",
                "test.owner@1",
                "test.required@1",
            ] {
                assert_eq!(
                    world.component_json(id, name)?.as_ref(),
                    entity.components.get(name),
                    "current component at {id}/{name}"
                );
            }
        }
        OBSERVED.with(|observed| assert_eq!(observed.borrow().as_ref(), Some(&current)));
        Ok(())
    }
    let mut builder = builder();
    builder
        .model_registry_mut()
        .register_scene_validator("test.observe_projection", |scene| {
            OBSERVED.with(|observed| *observed.borrow_mut() = Some(scene.clone()));
            Vec::new()
        })
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.projection"), |world, _| {
            assert!(world.query::<Sparse>().is_empty());
            assert_eq!(world.scene()?, scene());
            assert_validation_projection_matches_scene(world)?;
            world.insert(A, Owner { value: 7 })?;
            world.insert(A, Sparse { value: 9 })?;
            let mut expected = scene();
            expected.entities.get_mut(A).unwrap().components.extend([
                ("test.owner@1".into(), json!({"value":7})),
                ("test.required@1".into(), json!({"value":0})),
                ("test.sparse@1".into(), json!({"value":9})),
            ]);
            assert_eq!(
                world.scene()?,
                expected,
                "automatic required and sparse components are serialized"
            );
            assert_validation_projection_matches_scene(world)?;
            assert_eq!(world.query::<Sparse>(), vec![A]);
            world.get_mut::<Sparse>(A).unwrap().value = 11;
            expected
                .entities
                .get_mut(A)
                .unwrap()
                .components
                .insert("test.sparse@1".into(), json!({"value":11}));
            assert_eq!(world.scene()?, expected, "values must never be cached");
            assert_validation_projection_matches_scene(world)?;
            world.remove_component::<Sparse>(A)?;
            expected
                .entities
                .get_mut(A)
                .unwrap()
                .components
                .remove("test.sparse@1");
            assert_eq!(world.scene()?, expected);
            assert!(
                world.query::<Sparse>().is_empty(),
                "registered type may have no surviving instances"
            );
            assert_validation_projection_matches_scene(world)?;
            world.insert(B, Sparse { value: 13 })?;
            assert_validation_projection_matches_scene(world)?;
            assert_eq!(world.query::<Sparse>(), vec![B]);
            // The atomic batch swaps in a new ECS with its own component/archetype IDs.
            let replacement = definition();
            world.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(A.into(), replacement)]),
                ..Default::default()
            })?;
            let mut expected = scene();
            expected
                .entities
                .get_mut(B)
                .unwrap()
                .components
                .insert("test.sparse@1".into(), json!({"value":13}));
            assert_eq!(world.scene()?, expected);
            assert_validation_projection_matches_scene(world)?;
            assert!(world.query::<Owner>().is_empty());
            assert_eq!(world.query::<Sparse>(), vec![B]);
            Ok(())
        })
        .unwrap();
    let mut engine = builder.build(scene(), 0).unwrap();
    let before = engine.checkpoint().unwrap();
    engine.restore(before.clone()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), before);
    assert_validation_projection_matches_scene(engine.world()).unwrap();
}

#[test]
fn component_reads_distinguish_absence_null_and_invalid_wire_values() {
    #[derive(Component, Clone, Serialize, Deserialize)]
    struct Nullable(Option<u64>);
    const NAME: &str = "test.nullable@1";
    let mut builder = builder();
    builder
        .register_component::<Nullable>(NAME, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.read_one"), |world, _| {
            assert_eq!(world.component_json(A, NAME)?, None);
            assert_eq!(
                world.component_json("missing", NAME).unwrap_err(),
                "Unknown entity missing"
            );
            assert_eq!(
                world.component_json(A, "unregistered").unwrap_err(),
                "Unknown component unregistered"
            );

            world.insert(A, Nullable(Some(0)))?;
            assert_eq!(world.component_json(A, NAME)?, Some(json!(0)));
            world.get_mut::<Nullable>(A).unwrap().0 = None;
            assert_eq!(world.component_json(A, NAME)?, Some(json!(null)));
            world.get_mut::<Nullable>(A).unwrap().0 = Some(1 << 53);
            let error = world.component_json(A, NAME).unwrap_err();
            assert!(error.contains("safe range"));
            assert_eq!(error, world.scene().unwrap_err());
            assert_eq!(world.component_json(B, NAME)?, None);
            assert_eq!(
                world.component_json(A, "engine.transform3d@1")?,
                Some(json!(Transform::default()))
            );
            world.remove_component::<Nullable>(A)?;
            assert_eq!(world.component_json(A, NAME)?, None);
            Ok(())
        })
        .unwrap();
    builder.build(scene(), 0).unwrap();
}

#[derive(Component, Clone, Deserialize)]
struct Fails<const N: u8> {
    fail: bool,
}

impl<const N: u8> Serialize for Fails<N> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.fail {
            return Err(serde::ser::Error::custom(format!("codec-{N}")));
        }
        json!({"fail":false}).serialize(s)
    }
}

#[test]
fn codec_failures_keep_registered_name_order_after_archetype_changes() {
    let mut builder = EngineBuilder::new();
    // Insertion order and Rust type order deliberately differ from public names.
    builder
        .register_component::<Fails<1>>("test.z@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<Fails<2>>("test.a@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.errors"), |world, _| {
            world.insert(A, Fails::<1> { fail: false })?;
            world.insert(A, Fails::<2> { fail: false })?;
            world.scene()?;
            world.validate()?;
            world.get_mut::<Fails<1>>(A).unwrap().fail = true;
            world.get_mut::<Fails<2>>(A).unwrap().fail = true;
            assert_eq!(world.component_json(A, "test.z@1").unwrap_err(), "codec-1");
            assert_eq!(world.component_json(A, "test.a@1").unwrap_err(), "codec-2");
            assert_eq!(world.scene().unwrap_err(), "codec-2");
            assert_eq!(world.validate().unwrap_err(), "codec-2");
            world.get_mut::<Fails<2>>(A).unwrap().fail = false;
            assert_eq!(world.scene().unwrap_err(), "codec-1");
            assert_eq!(world.validate().unwrap_err(), "codec-1");
            world.get_mut::<Fails<1>>(A).unwrap().fail = false;
            world.validate()?;
            Ok(())
        })
        .unwrap();
    builder.build(scene(), 0).unwrap();
}

#[test]
fn projected_mutations_are_validated_before_publication_and_restore_recovers() {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Required>("test.required@1", json!({}), |value| {
            if value.value > 10 {
                Err("Value exceeds ten".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    let mut source = scene();
    for definition in source.entities.values_mut() {
        definition
            .components
            .insert("test.required@1".into(), json!({"value":0}));
    }
    builder
        .add_system(
            SystemDescriptor::new("test.invalid_mutation"),
            |world, _| {
                // Mutable typed access bypasses insertion validation. The next complete
                // projection must still validate both actors in stable entity order.
                world.get_mut::<Required>(B).unwrap().value = 12;
                world.get_mut::<Required>(A).unwrap().value = 11;
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(source, 0).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    let error = engine.step(Default::default()).unwrap_err();
    let diagnostics: Vec<engine_model::Diagnostic> = serde_json::from_str(&error).unwrap();
    assert_eq!(diagnostics.len(), 2);
    for (diagnostic, id) in diagnostics.iter().zip([A, B]) {
        assert_eq!(diagnostic.code, "invalid_component");
        assert_eq!(
            diagnostic.path,
            format!("/entities/{id}/components/test.required@1")
        );
        assert_eq!(diagnostic.message, "Value exceeds ten");
    }
    assert!(engine.checkpoint().is_err());
    assert!(
        engine
            .step(Default::default())
            .unwrap_err()
            .contains("faulted")
    );
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.snapshot().unwrap(), before);
}
