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
    let mut b = EngineBuilder::new();
    b.register_component::<Required>("test.required@1", json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<Owner>("test.owner@1", json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<Sparse>("test.sparse@1", json!({}), |_| Ok(()))
        .unwrap();
    b
}
#[test]
fn projection_tracks_insert_remove_required_sparse_and_replaced_ecs_storage() {
    let mut b = builder();
    b.add_startup_system(SystemDescriptor::new("test.projection"), |w, _| {
        assert!(w.query::<Sparse>().is_empty());
        assert_eq!(w.scene()?, scene());
        w.insert(A, Owner { value: 7 })?;
        w.insert(A, Sparse { value: 9 })?;
        let mut expected = scene();
        expected.entities.get_mut(A).unwrap().components.extend([
            ("test.owner@1".into(), json!({"value":7})),
            ("test.required@1".into(), json!({"value":0})),
            ("test.sparse@1".into(), json!({"value":9})),
        ]);
        assert_eq!(
            w.scene()?,
            expected,
            "automatic required and sparse components are serialized"
        );
        assert_eq!(w.query::<Sparse>(), vec![A]);
        w.get_mut::<Sparse>(A).unwrap().value = 11;
        expected
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .insert("test.sparse@1".into(), json!({"value":11}));
        assert_eq!(w.scene()?, expected, "values must never be cached");
        w.remove_component::<Sparse>(A)?;
        expected
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .remove("test.sparse@1");
        assert_eq!(w.scene()?, expected);
        assert!(
            w.query::<Sparse>().is_empty(),
            "registered type may have no surviving instances"
        );
        w.insert(B, Sparse { value: 13 })?;
        assert_eq!(w.query::<Sparse>(), vec![B]);
        // The atomic batch swaps in a new ECS with its own component/archetype IDs.
        let replacement = definition();
        w.apply_entity_batch(EntityBatch {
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
        assert_eq!(w.scene()?, expected);
        assert!(w.query::<Owner>().is_empty());
        assert_eq!(w.query::<Sparse>(), vec![B]);
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 0).unwrap();
    let before = e.checkpoint().unwrap();
    e.restore(before.clone()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), before);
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
    let mut b = EngineBuilder::new();
    // Insertion order and Rust type order deliberately differ from public names.
    b.register_component::<Fails<1>>("test.z@1", json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<Fails<2>>("test.a@1", json!({}), |_| Ok(()))
        .unwrap();
    b.add_startup_system(SystemDescriptor::new("test.errors"), |w, _| {
        w.insert(A, Fails::<1> { fail: false })?;
        w.insert(A, Fails::<2> { fail: false })?;
        w.scene()?;
        w.get_mut::<Fails<1>>(A).unwrap().fail = true;
        w.get_mut::<Fails<2>>(A).unwrap().fail = true;
        assert_eq!(w.scene().unwrap_err(), "codec-2");
        w.get_mut::<Fails<2>>(A).unwrap().fail = false;
        assert_eq!(w.scene().unwrap_err(), "codec-1");
        w.get_mut::<Fails<1>>(A).unwrap().fail = false;
        Ok(())
    })
    .unwrap();
    b.build(scene(), 0).unwrap();
}

#[test]
fn projected_mutations_are_validated_before_publication_and_restore_recovers() {
    let mut b = EngineBuilder::new();
    b.register_component::<Required>("test.required@1", json!({}), |value| {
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
    b.add_system(SystemDescriptor::new("test.invalid_mutation"), |w, _| {
        // Mutable typed access bypasses insertion validation. The next complete
        // projection must still validate both actors in stable entity order.
        w.get_mut::<Required>(B).unwrap().value = 12;
        w.get_mut::<Required>(A).unwrap().value = 11;
        Ok(())
    })
    .unwrap();
    let mut engine = b.build(source, 0).unwrap();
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
