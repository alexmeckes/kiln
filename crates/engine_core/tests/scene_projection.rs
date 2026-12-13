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

mod component_hash {
    use super::*;
    use engine_core::{CheckedComponentEncoder, Engine, u64_to_json_checked};
    use serde_json::Value;
    use std::cell::RefCell;

    const NUMBER: &str = "test.number@1";
    const SAFE: u64 = (1 << 53) - 1;

    #[derive(Component, Clone, Serialize, Deserialize)]
    #[component(storage = "SparseSet")]
    struct Number(Option<u64>);

    thread_local! {
        static CHECKED: RefCell<Vec<Option<u64>>> = const { RefCell::new(Vec::new()) };
    }

    impl CheckedComponentEncoder for Number {
        fn encode_checked(&self, name: &str) -> Result<Value, String> {
            // Test-only observation. The result matches the default checked encoder.
            CHECKED.with(|calls| calls.borrow_mut().push(self.0));
            match self.0 {
                Some(value) => u64_to_json_checked(value, name),
                None => Ok(Value::Null),
            }
        }
    }

    fn hash_builder() -> EngineBuilder {
        let mut builder = EngineBuilder::new();
        builder
            .register_component::<Number>(NUMBER, json!({}), |_| Ok(()))
            .unwrap()
            .set_component_encode_checked::<Number>(NUMBER)
            .unwrap()
            .enable_runtime_component_validation::<Number>(NUMBER, |n| {
                n.0.is_some_and(|value| value <= SAFE)
            })
            .unwrap()
            .enable_runtime_component_hash::<Number>(NUMBER)
            .unwrap();
        builder
    }

    fn source() -> Scene {
        let mut source = scene();
        for (id, value) in [(A, json!(SAFE)), (B, Value::Null)] {
            let entity = source.entities.get_mut(id).unwrap();
            entity.components.insert(NUMBER.into(), value);
        }
        source
    }

    fn assert_checked(digest: &[Option<u64>], snapshot: &[Option<u64>], fast: &[Option<u64>]) {
        // With decimal f32 transport the opt-in must stay on the full codec
        // path. An engine can inherit this setting from a downstream crate.
        let exact = json!(0.1_f32).as_f64() == Some(f64::from(0.1_f32));
        assert_eq!(digest, if exact { fast } else { snapshot });
    }

    fn assert_hash(engine: &Engine, checked: &[Option<u64>]) -> String {
        CHECKED.with_borrow_mut(Vec::clear);
        let hash = engine.state_hash().unwrap();
        let calls = CHECKED.take();
        assert_eq!(hash, engine.snapshot().unwrap().state_hash);
        CHECKED.with_borrow(|snapshot| assert_checked(&calls, snapshot, checked));
        hash
    }

    #[test]
    fn hash_tracks_live_sparse_values_and_distinguishes_null_from_absence() {
        let engine = hash_builder().build(source(), 7).unwrap();
        let checkpoint = engine.checkpoint().unwrap();
        assert_eq!(checkpoint.scene, source());
        let initial = assert_hash(&engine, &[None]);
        assert_eq!(
            CHECKED.take(),
            [Some(SAFE), None],
            "snapshot stays complete"
        );

        // Keep the tick and source revision fixed. Only the live values change.
        let missing = engine
            .edited_candidate(|world| {
                world.remove_component::<Number>(B)?;
                Ok(())
            })
            .unwrap();
        assert_ne!(assert_hash(&missing, &[]), initial);
        let mut edited = engine
            .edited_candidate(|world| {
                world.get_mut::<Number>(A).unwrap().0 = Some(11);
                world.get_mut::<Number>(B).unwrap().0 = Some(17);
                Ok(())
            })
            .unwrap();
        assert_ne!(assert_hash(&edited, &[]), initial);
        edited.restore(checkpoint).unwrap();
        assert_eq!(assert_hash(&edited, &[None]), initial);
    }

    #[test]
    fn hash_requires_an_exact_live_registration_and_checked_encoder() {
        let mut unpaired = builder();
        assert!(
            unpaired
                .enable_runtime_component_hash::<Sparse>("test.sparse@1")
                .is_err()
        );
        unpaired
            .enable_runtime_component_validation::<Sparse>("test.sparse@1", |_| true)
            .unwrap();
        assert!(
            unpaired
                .enable_runtime_component_hash::<Owner>("test.sparse@1")
                .is_err()
        );

        let mut replaced = hash_builder();
        let model = replaced.model_registry_mut();
        model.remove(NUMBER);
        model
            .register::<Number>(NUMBER, json!({}), |_| Ok(()))
            .unwrap();
        model
            .enable_runtime_component_validation::<Number>(NUMBER)
            .unwrap();
        let mut rebound = hash_builder();
        rebound
            .set_component_encode_checked::<Number>(NUMBER)
            .unwrap();
        for builder in [replaced, rebound] {
            let engine = builder.build(source(), 0).unwrap();
            assert_hash(&engine, &[Some(SAFE), None]);
        }
    }

    #[test]
    fn hash_keeps_checked_numeric_and_custom_codec_errors_in_name_order() {
        for (name, message, checked) in [
            ("test.a@1", "codec-1", vec![]),
            ("test.z@1", "safe range", vec![Some(SAFE + 1)]),
        ] {
            let mut builder = hash_builder();
            builder
                .register_component::<Fails<1>>(name, json!({}), |_| Ok(()))
                .unwrap();
            let mut source = source();
            let entity = source.entities.get_mut(B).unwrap();
            entity.components.insert(name.into(), json!({"fail":false}));
            builder
                .add_system(SystemDescriptor::new("test.break_codecs"), |world, _| {
                    world.get_mut::<Number>(B).unwrap().0 = Some(SAFE + 1);
                    world.get_mut::<Fails<1>>(B).unwrap().fail = true;
                    Ok(())
                })
                .unwrap();
            let mut engine = builder.build(source, 0).unwrap();
            engine.step(Default::default()).unwrap_err();
            CHECKED.with_borrow_mut(Vec::clear);
            let error = engine.snapshot().unwrap_err();
            let snapshot = CHECKED.take();
            assert!(error.contains(message), "{error}");
            assert_eq!(engine.state_hash().unwrap_err(), error);
            assert_checked(&CHECKED.take(), &snapshot, &checked);
        }
    }
}

mod checked_resources {
    use super::*;

    const COUNT: &str = "test.count@1";
    const OTHER: &str = "test.other@1";

    #[test]
    fn checked_read_is_local_and_follows_edits_and_restore() -> Result<(), String> {
        let mut builder = EngineBuilder::new();
        builder.register_resource(COUNT, None::<u64>, |value| match value {
            Some(0) => Err("Zero is semantically invalid".into()),
            _ => Ok(()),
        })?;
        builder.register_resource(OTHER, Fails::<3> { fail: false }, |_| Ok(()))?;
        let engine = builder.build(scene(), 0)?;
        let checkpoint = engine.checkpoint()?;
        let world = engine.world();
        assert_eq!(world.checked_resource_json(COUNT)?, json!(null));
        assert_eq!(
            world.checked_resource_json("missing").unwrap_err(),
            "Unknown resource missing"
        );

        let mut edited = engine.edited_candidate(|world| {
            // A read during an edit must skip both the validator and the other codec.
            *world.resource_mut::<Option<u64>>().unwrap() = Some(0);
            world.resource_mut::<Fails<3>>().unwrap().fail = true;
            assert_eq!(world.checked_resource_json(COUNT)?, json!(0));
            assert_eq!(world.checked_resource_json(OTHER).unwrap_err(), "codec-3");
            world.resource_mut::<Fails<3>>().unwrap().fail = false;
            *world.resource_mut::<Option<u64>>().unwrap() = Some((1 << 53) - 1);
            Ok(())
        })?;
        let live = edited.world().checked_resource_json(COUNT)?;
        assert_eq!(live, json!((1_u64 << 53) - 1));
        assert_eq!(live, edited.snapshot()?.resources[COUNT]);
        edited.restore(checkpoint)?;
        assert_eq!(edited.world().checked_resource_json(COUNT)?, json!(null));
        Ok(())
    }

    #[test]
    fn checked_reads_reproduce_snapshot_wire_and_decode_errors() -> Result<(), String> {
        let mut builder = EngineBuilder::new();
        builder.register_resource(COUNT, 0_u64, |_| Ok(()))?;
        builder.register_resource(OTHER, 1.0_f64, |_| Ok(()))?;
        let engine = builder.build(scene(), 0)?;
        let oversized = engine.edited_candidate(|world| {
            *world.resource_mut::<u64>().unwrap() = 1 << 53;
            Ok(())
        })?;
        let nonfinite = engine.edited_candidate(|world| {
            *world.resource_mut::<f64>().unwrap() = f64::NAN;
            Ok(())
        })?;
        for (candidate, name, encoded) in [
            (oversized, COUNT, json!(1_u64 << 53)),
            (nonfinite, OTHER, json!(null)),
        ] {
            let world = candidate.world();
            assert_eq!(world.resource_json(name)?, encoded);
            let error = world.checked_resource_json(name).unwrap_err();
            if name == COUNT {
                assert!(
                    error.contains(COUNT) && error.contains("safe range"),
                    "{error}"
                );
            }
            assert_eq!(error, candidate.snapshot().unwrap_err());
            assert_eq!(error, candidate.state_hash().unwrap_err());
        }
        Ok(())
    }
}

mod builtin_hash {
    use super::*;
    use engine_core::{Body, Shape, Sprite, SystemFn};
    use engine_model::{BODY, SHAPE, TRANSFORM};

    const SPRITE: &str = "engine.sprite@1";

    #[test]
    fn digest_includes_empty_maps_parent_links_and_utf8_metadata() -> Result<(), String> {
        let mut source = scene();
        source.label = "Île — 森".into();
        source.entities.clear();
        let empty = EngineBuilder::new().build(source.clone(), 5)?;
        assert_eq!(empty.state_hash()?, empty.snapshot()?.state_hash);

        source.entities.insert(A.into(), definition());
        source.entities.insert(
            B.into(),
            EntityDef {
                label: "Empty 🧩".into(),
                parent: None,
                components: BTreeMap::new(),
            },
        );
        source.entities.insert(
            "bc000000-0000-4000-8000-000000000003".into(),
            EntityDef {
                label: "Child".into(),
                parent: Some(A.into()),
                ..definition()
            },
        );
        let engine = EngineBuilder::new().build(source, 5)?;
        let snapshot = engine.snapshot()?;
        assert!(snapshot.scene.entities[B].components.is_empty());
        assert_eq!(engine.state_hash()?, snapshot.state_hash);
        Ok(())
    }

    fn source() -> Scene {
        let mut source = scene();
        source.entities.get_mut(A).unwrap().components.extend([
            (
                SHAPE.into(),
                json!({"kind":"capsule", "color":[0.1, 0.4, 0.75]}),
            ),
            (BODY.into(), json!({"kind":"dynamic", "solid":true})),
        ]);
        source.entities.get_mut(B).unwrap().components.insert(
            SPRITE.into(),
            json!({
                "texture":"a".repeat(64), "size":[2.3, 1.1], "anchor":[0.2, 0.7],
                "uv_rect":[0.1, 0.2, 0.9, 1.0], "tint":[2.5, 0.4, 0.7, 0.9],
                "blend":"additive",
                "layer":-17, "flip_x":true, "orientation":"camera_plane",
                "pixel_scale":true, "depth":"pivot", "alpha":"cutout", "outline_ids":false
            }),
        );
        source
    }

    #[test]
    fn hash_matches_mixed_builtin_components_through_edits_and_restore() -> Result<(), String> {
        let engine = EngineBuilder::new().build(source(), 17)?;
        let before = engine.snapshot()?;
        let sprite = &before.scene.entities[B].components[SPRITE];
        assert_eq!(sprite["blend"], "additive");
        assert_eq!(sprite["tint"][0], 2.5);
        assert_eq!(engine.state_hash()?, before.state_hash);
        let checkpoint = engine.checkpoint()?;
        let mut edited = engine.edited_candidate(|world| {
            world.get_mut::<Transform>(B).unwrap().translation = [-0.0, 0.1, -3.7];
            world.get_mut::<Body>(A).unwrap().solid = false;
            world.get_mut::<Shape>(A).unwrap().color[1] = 0.9;
            // Default pixel fields must disappear from both hash inputs.
            *world.get_mut::<Sprite>(B).unwrap() = Sprite {
                texture: "b".repeat(64),
                ..Default::default()
            };
            Ok(())
        })?;
        let changed = edited.state_hash()?;
        assert_ne!(changed, before.state_hash);
        let after = edited.snapshot()?;
        assert!(
            after.scene.entities[B].components[SPRITE]
                .get("blend")
                .is_none()
        );
        assert_eq!(changed, after.state_hash);

        // The outline flag is serialized independently of the pixel sprite fields.
        let no_outline = edited.edited_candidate(|world| {
            world.get_mut::<Sprite>(B).unwrap().outline_ids = false;
            Ok(())
        })?;
        let snapshot = no_outline.snapshot()?;
        assert_eq!(
            snapshot.scene.entities[B].components[SPRITE]["outline_ids"],
            json!(false)
        );
        assert_ne!(snapshot.state_hash, changed);
        assert_eq!(no_outline.state_hash()?, snapshot.state_hash);

        edited.restore(checkpoint)?;
        assert_eq!(edited.state_hash()?, before.state_hash);
        assert_eq!(edited.snapshot()?, before);
        Ok(())
    }

    #[test]
    fn hash_preserves_builtin_wire_errors_without_rerunning_validation() -> Result<(), String> {
        fn check(name: &str, mutate: SystemFn) -> Result<(), String> {
            let mut builder = EngineBuilder::new();
            builder.add_system(SystemDescriptor::new("test.invalid_builtin"), mutate)?;
            let mut engine = builder.build(source(), 17)?;
            engine.step(Default::default()).unwrap_err();
            let expected = engine.snapshot().map(|snapshot| snapshot.state_hash);
            if name == BODY {
                // An invalid kind faults the step but still has a valid JSON encoding.
                assert!(expected.is_ok());
            } else {
                let error = expected.as_ref().unwrap_err();
                assert!(
                    error.contains(name) && error.contains("safe range"),
                    "{error}"
                );
            }
            assert_eq!(engine.state_hash(), expected);
            Ok(())
        }
        check(TRANSFORM, |world, _| {
            world.get_mut::<Transform>(A).unwrap().translation[2] = f32::MAX;
            Ok(())
        })?;
        check(SHAPE, |world, _| {
            world.get_mut::<Shape>(A).unwrap().color[0] = -f32::MAX;
            Ok(())
        })?;
        check(SPRITE, |world, _| {
            world.get_mut::<Sprite>(B).unwrap().tint[3] = f32::MAX;
            Ok(())
        })?;
        check(BODY, |world, _| {
            world.get_mut::<Body>(A).unwrap().kind = "unknown".into();
            Ok(())
        })
    }
}
