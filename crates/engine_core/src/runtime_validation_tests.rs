use super::*;
use serde::ser::{Error as _, SerializeStruct};

const ENTITY: &str = "bc200000-0000-4000-8000-000000000001";
const PAYLOAD: &str = "test.a_payload@1";
const LATER: &str = "test.z_later@1";
const BLOCKER: &str = "test.blocker@1";

thread_local! {
    static CALLS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
    static LATER_PROJECTIONS: std::cell::Cell<(usize, Option<usize>)> = const { std::cell::Cell::new((0, None)) };
}

fn record(call: &'static str) {
    CALLS.with(|calls| calls.borrow_mut().push(call));
}

fn calls() -> Vec<&'static str> {
    CALLS.with(|calls| std::mem::take(&mut *calls.borrow_mut()))
}

// Test-only instrumentation observes actual codec calls. The adapter's
// eligibility remains a promise about roundtrip values and numeric transport.
#[derive(Component, Clone, Deserialize)]
struct Payload {
    number: f32,
    wide: u64,
    text: String,
    fail: bool,
}

impl Serialize for Payload {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        record("encode_payload");
        let mut fields = serializer.serialize_struct("Payload", 4)?;
        fields.serialize_field("number", &self.number)?;
        fields.serialize_field("wide", &self.wide)?;
        if self.fail {
            return Err(S::Error::custom(
                "payload codec failed after numeric fields",
            ));
        }
        fields.serialize_field("text", &self.text)?;
        fields.serialize_field("fail", &self.fail)?;
        fields.end()
    }
}

fn validate_payload(value: &Payload) -> Result<(), String> {
    record("validate_payload");
    if value.number < 0. {
        Err("Payload number must be nonnegative".into())
    } else {
        Ok(())
    }
}

fn eligible(value: &Payload) -> bool {
    !value.fail
        && value.number.is_finite()
        && f64::from(value.number).abs() <= 9_007_199_254_740_991.
        && value.wide <= 9_007_199_254_740_991
}

#[derive(Component, Clone, Deserialize)]
struct Later {
    fail: bool,
}

impl Serialize for Later {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        record("encode_later");
        let fail_this_projection = LATER_PROJECTIONS.with(|projections| {
            let (calls, fail_at) = projections.get();
            projections.set((calls + 1, fail_at));
            fail_at == Some(calls + 1)
        });
        if fail_this_projection {
            return Err(S::Error::custom(
                "later codec failed at selected projection",
            ));
        }
        if self.fail {
            return Err(S::Error::custom("later codec failed"));
        }
        json!({"fail":false}).serialize(serializer)
    }
}

#[derive(Component, Clone, Deserialize, Serialize)]
struct Blocker {}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Payload>(PAYLOAD, json!({}), validate_payload)
        .unwrap();
    builder
        .enable_runtime_component_validation::<Payload>(PAYLOAD, eligible)
        .unwrap();
    builder
        .register_component::<Later>(LATER, json!({}), |_| {
            record("validate_later");
            Ok(())
        })
        .unwrap();
    builder
        .register_component::<Blocker>(BLOCKER, json!({}), |_| Ok(()))
        .unwrap();
    builder
}

fn source() -> Scene {
    Scene {
        schema_version: 1,
        id: "bc200000-0000-4000-8000-000000000000".into(),
        label: "Live projection contract".into(),
        entities: BTreeMap::from([(
            ENTITY.into(),
            EntityDef {
                label: "Complete metadata".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        PAYLOAD.into(),
                        json!({"number":1.,"wide":1,"text":"a".repeat(64),"fail":false}),
                    ),
                    (LATER.into(), json!({"fail":false})),
                ]),
            },
        )]),
    }
}

fn legacy(world: &EngineWorld) -> Result<(), String> {
    let errors = world.scene()?.validate_with_registry(&world.registry.model);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(serde_json::to_string(&errors).unwrap())
    }
}

#[test]
fn runtime_projection_omits_only_internal_payload_and_public_observations_stay_complete() {
    let mut engine = builder().build(source(), 3).unwrap();
    calls();
    engine.world.validate().unwrap();
    assert_eq!(
        calls(),
        ["encode_later", "validate_payload", "validate_later"]
    );
    let scene = engine.world.scene().unwrap();
    assert_eq!(calls(), ["encode_payload", "encode_later"]);
    assert_eq!(scene.entities[ENTITY].components[PAYLOAD]["wide"], json!(1));
    assert_eq!(engine.snapshot().unwrap().scene, scene);
    assert!(calls().contains(&"encode_payload"));
    let checkpoint = engine.checkpoint().unwrap();
    assert_eq!(checkpoint.scene, scene);
    assert_eq!(
        calls()
            .iter()
            .filter(|call| **call == "encode_payload")
            .count(),
        1
    );

    // Ordinary mutable access need not opt into change tracking. A new
    // immutable observation always borrows the current value.
    engine.world.get_mut::<Payload>(ENTITY).unwrap().number = -2.;
    assert_eq!(engine.world.validate(), legacy(&engine.world));
    engine.world.get_mut::<Payload>(ENTITY).unwrap().number = 0.5;
    engine.world.validate().unwrap();
    assert_eq!(
        engine.world.scene().unwrap().entities[ENTITY].components[PAYLOAD]["number"],
        json!(0.5)
    );
    engine.restore(checkpoint.clone()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
}

#[test]
fn runtime_projection_opaque_raw_and_context_callbacks_get_full_original_values() {
    for context in [false, true] {
        let mut builder = builder();
        if context {
            builder
                .model_registry_mut()
                .register_context_scene_validator("custom.context", |context| {
                    let scene = context.scene();
                    assert!(scene.entities[ENTITY].components[PAYLOAD].is_object());
                    assert_eq!(
                        context
                            .decode::<Payload>(ENTITY, PAYLOAD)
                            .unwrap()
                            .unwrap()
                            .wide,
                        1
                    );
                    record("custom");
                    Vec::new()
                })
                .unwrap();
        } else {
            builder
                .model_registry_mut()
                .register_scene_validator("custom.raw", |scene| {
                    assert!(scene.entities[ENTITY].components[PAYLOAD].is_object());
                    record("custom");
                    Vec::new()
                })
                .unwrap();
        }
        // Certifying a later callback batch must never certify an earlier
        // unknown callback, even after cloning the registry/builder.
        let before = builder
            .model_registry_mut()
            .capture_scene_validator_registrations();
        builder
            .model_registry_mut()
            .register_scene_validator("paired.later", |_| Vec::new())
            .unwrap();
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(&before, &BTreeSet::new(), &BTreeSet::new())
            .unwrap();
        let engine = builder.clone().build(source(), 0).unwrap();
        calls();
        engine.world.validate().unwrap();
        assert_eq!(
            calls(),
            [
                "encode_payload",
                "encode_later",
                "validate_payload",
                "validate_later",
                "custom"
            ]
        );
    }
}

#[test]
fn scene_overlay_new_reader_sees_complete_surviving_payload_only_when_needed() {
    let mut builder = builder();
    let registry = builder.model_registry_mut();
    registry
        .register_scene_validator("overlay.reader", |scene| {
            if scene
                .entities
                .values()
                .any(|e| e.components.contains_key(BLOCKER))
            {
                assert_eq!(scene.entities[ENTITY].components[PAYLOAD]["wide"], 1);
                record("reader");
            }
            Vec::new()
        })
        .unwrap();
    registry
        .declare_builtin_scene_validator_reads(
            "overlay.reader",
            &[],
            &[(&[BLOCKER], &[PAYLOAD])],
            Some(&[BLOCKER]),
        )
        .unwrap();
    fn incoming_reader() -> BTreeMap<String, EntityDef> {
        BTreeMap::from([(
            "bc200000-0000-4000-8000-000000000002".into(),
            EntityDef {
                label: "Reader".into(),
                parent: None,
                components: BTreeMap::from([(BLOCKER.into(), json!({}))]),
            },
        )])
    }
    builder.enable_restore_overlay_reuse();
    builder.add_restore_validator(|world| {
        assert!(world.validate_scene_overlay(&incoming_reader())?.is_empty());
        Ok(())
    });
    let mut engine = builder.build(source(), 0).unwrap();
    calls();
    engine.step(InputState::default()).unwrap();
    let observed = calls();
    assert!(observed.contains(&"encode_payload"));
    assert!(observed.contains(&"reader"));
    let incoming = incoming_reader();
    calls();
    assert!(
        engine
            .world
            .validate_scene_overlay(&incoming)
            .unwrap()
            .is_empty()
    );
    let observed = calls();
    assert!(observed.contains(&"encode_payload"));
    assert!(observed.contains(&"reader"));
    assert!(
        engine
            .world
            .validate_scene_overlay(&BTreeMap::new())
            .unwrap()
            .is_empty()
    );
    let observed = calls();
    assert!(observed.contains(&"validate_payload"));
    assert!(!observed.contains(&"encode_payload"));
    assert!(!observed.contains(&"reader"));
}

#[test]
fn runtime_projection_paired_metadata_blockers_and_declared_reads_are_conservative() {
    for reads_payload in [false, true] {
        let mut builder = builder();
        let before = builder
            .model_registry_mut()
            .capture_scene_validator_registrations();
        builder
            .model_registry_mut()
            .register_scene_validator("paired.metadata", |scene| {
                assert_eq!(scene.entities[ENTITY].label, "Complete metadata");
                assert_eq!(scene.entities[ENTITY].parent, None);
                assert!(scene.entities[ENTITY].components.contains_key(PAYLOAD));
                record("paired");
                Vec::new()
            })
            .unwrap();
        let reads = if reads_payload {
            BTreeSet::from([PAYLOAD.into()])
        } else {
            BTreeSet::new()
        };
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(&before, &reads, &BTreeSet::from([BLOCKER.into()]))
            .unwrap();
        let mut engine = builder.build(source(), 0).unwrap();
        calls();
        engine.world.validate().unwrap();
        assert_eq!(calls().contains(&"encode_payload"), reads_payload);
        engine.world.insert(ENTITY, Blocker {}).unwrap();
        calls();
        engine.world.validate().unwrap();
        assert!(calls().contains(&"encode_payload"));
        engine.world.remove_component::<Blocker>(ENTITY).unwrap();
        calls();
        engine.world.validate().unwrap();
        assert_eq!(calls().contains(&"encode_payload"), reads_payload);
    }
}

#[test]
fn runtime_projection_and_component_projection_replaced_specs_and_assets_disable_adapter() {
    for replacement in ["assets", "raw", "typed", "typed_reenabled"] {
        let mut builder = builder();
        if replacement == "assets" {
            builder
                .register_component_asset_references(
                    PAYLOAD,
                    vec![AssetReferenceDeclaration::new(
                        AssetKind::Texture,
                        [AssetPathSegment::field("text")],
                    )],
                )
                .unwrap();
        } else {
            let registry = builder.model_registry_mut();
            registry.remove(PAYLOAD);
            if replacement == "raw" {
                registry
                    .register_raw(PAYLOAD, json!({}), |value, _| {
                        assert!(value.is_object());
                        record("replacement");
                        Vec::new()
                    })
                    .unwrap();
            } else {
                registry
                    .register::<Payload>(PAYLOAD, json!({}), |_| {
                        record("replacement");
                        Ok(())
                    })
                    .unwrap();
                if replacement == "typed_reenabled" {
                    // A model-only flag cannot reattach the core codec's guard
                    // to a newly registered semantic callback accidentally.
                    registry
                        .enable_runtime_component_validation::<Payload>(PAYLOAD)
                        .unwrap();
                }
            }
        }
        let engine = builder.build(source(), 0).unwrap();
        calls();
        engine.world.validate().unwrap();
        assert!(calls().contains(&"encode_payload"), "{replacement}");
        engine.world.check_component_projection().unwrap();
        assert_eq!(calls(), ["encode_payload", "encode_later"], "{replacement}");
    }
}

#[test]
fn component_projection_has_no_scene_consumers_or_semantic_callbacks() {
    let mut builder = builder();
    builder
        .model_registry_mut()
        .register_scene_validator("opaque.raw", |scene| {
            assert!(scene.entities[ENTITY].components[PAYLOAD].is_object());
            record("raw_scene");
            Vec::new()
        })
        .unwrap();
    builder
        .model_registry_mut()
        .register_context_scene_validator("opaque.context", |context| {
            assert!(context.scene().entities[ENTITY].components[PAYLOAD].is_object());
            record("context_scene");
            Vec::new()
        })
        .unwrap();
    let mut engine = builder.build(source(), 0).unwrap();
    let before = engine.snapshot().unwrap();
    calls();
    engine.world.check_component_projection().unwrap();
    assert_eq!(calls(), ["encode_later"]);
    assert_eq!(engine.snapshot().unwrap(), before);
    assert_eq!(calls(), ["encode_payload", "encode_later"]);

    // Projection admission deliberately does not claim semantic validity.
    engine.world.get_mut::<Payload>(ENTITY).unwrap().number = -1.;
    engine.world.check_component_projection().unwrap();
    assert_eq!(calls(), ["encode_later"]);
    assert!(engine.world.validate().is_err());
}

#[test]
fn component_projection_ineligible_numbers_preserve_public_codec_and_wire_results() {
    let mut engine = builder().build(source(), 0).unwrap();
    for (number, wide, fail) in [
        (f32::NAN, 1, false),
        (f32::INFINITY, 1, false),
        (f32::NEG_INFINITY, 1, false),
        (f32::MAX, 1, false),
        (-f32::MAX, 1, false),
        (1., u64::MAX, false),
        (1., u64::MAX, true),
    ] {
        let payload = engine.world.get_mut::<Payload>(ENTITY).unwrap();
        payload.number = number;
        payload.wide = wide;
        payload.fail = fail;
        calls();
        let expected = engine.world.scene().map(|_| ());
        let expected_calls = calls();
        assert_eq!(engine.world.check_component_projection(), expected);
        assert_eq!(calls(), expected_calls);
        // The codec is never speculatively executed and then restarted.
        assert_eq!(
            expected_calls
                .iter()
                .filter(|call| **call == "encode_payload")
                .count(),
            1
        );
    }
}

#[test]
fn composition_checks_discarded_base_components_before_startup() {
    let mut base = source();
    base.entities
        .get_mut(ENTITY)
        .unwrap()
        .components
        .get_mut(LATER)
        .unwrap()["fail"] = json!(true);
    let mut builder = builder();
    builder
        .add_startup_system(SystemDescriptor::new("test.observe_startup"), |_, _| {
            panic!("startup ran before admitting the base components")
        })
        .unwrap();

    // The target world is empty, but the fallible base codec still participates
    // in the public build contract.
    let error = builder
        .build_composed(base, 0, 4, BTreeMap::new(), BTreeMap::new())
        .err();
    assert_eq!(error.as_deref(), Some("later codec failed"));
}

#[test]
fn component_projection_retains_custom_codec_failure_on_a_second_projection() {
    let engine = builder().build(source(), 0).unwrap();
    let before = engine.snapshot().unwrap();
    calls();
    LATER_PROJECTIONS.with(|projections| projections.set((0, Some(2))));
    engine.world.validate().unwrap();
    assert_eq!(
        calls(),
        ["encode_later", "validate_payload", "validate_later"]
    );
    assert_eq!(
        engine.world.check_component_projection(),
        Err("later codec failed at selected projection".into())
    );
    assert_eq!(calls(), ["encode_later"]);
    assert_eq!(LATER_PROJECTIONS.with(|projections| projections.get().0), 2);
    LATER_PROJECTIONS.with(|projections| projections.set((0, None)));
    assert_eq!(engine.snapshot().unwrap(), before);
}

#[test]
fn runtime_projection_ineligible_values_keep_original_error_and_codec_order_without_restart() {
    let mut engine = builder().build(source(), 0).unwrap();
    for (number, wide, fail) in [
        (f32::NAN, 1, false),
        (f32::INFINITY, 1, false),
        (f32::NEG_INFINITY, 1, false),
        (1., u64::MAX, false),
        (1., u64::MAX, true),
    ] {
        let payload = engine.world.get_mut::<Payload>(ENTITY).unwrap();
        payload.number = number;
        payload.wide = wide;
        payload.fail = fail;
        calls();
        let actual = engine.world.validate();
        let observed = calls();
        assert_eq!(
            observed
                .iter()
                .filter(|call| **call == "encode_payload")
                .count(),
            1
        );
        assert_eq!(actual, legacy(&engine.world));
        if wide == u64::MAX {
            assert!(
                !observed.contains(&"encode_later"),
                "first codec/wire failure must stop projection"
            );
        }
    }
    let payload = engine.world.get_mut::<Payload>(ENTITY).unwrap();
    payload.number = 1.;
    payload.wide = 1;
    payload.fail = false;
    engine.world.get_mut::<Later>(ENTITY).unwrap().fail = true;
    calls();
    assert_eq!(engine.world.validate().unwrap_err(), "later codec failed");
    assert_eq!(calls(), ["encode_later"]);
    engine.world.get_mut::<Later>(ENTITY).unwrap().fail = false;
    engine.world.validate().unwrap();
}

#[test]
fn builtin_transform_shape_body_live_validation_and_fast_encode_match_legacy_exactly() {
    let scene = Scene {
        schema_version: 1,
        id: "bc200000-0000-4000-8000-000000000010".into(),
        label: "Builtin live parity".into(),
        entities: BTreeMap::from([(
            ENTITY.into(),
            EntityDef {
                label: "Actor".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!({"translation":[1.0,2.0,3.0],"rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,2.0,0.5]}),
                    ),
                    (
                        engine_model::SHAPE.into(),
                        json!({"kind":"box","color":[0.25,0.5,0.75]}),
                    ),
                    (
                        engine_model::BODY.into(),
                        json!({"kind":"dynamic","solid":true}),
                    ),
                ]),
            },
        )]),
    };
    let mut engine = EngineBuilder::new().build(scene, 7).unwrap();
    let encoded = engine.world.scene().unwrap();
    assert_eq!(
        encoded.entities[ENTITY].components[engine_model::TRANSFORM],
        serde_json::to_value(engine.world.get::<Transform>(ENTITY).unwrap()).unwrap()
    );
    assert_eq!(
        encoded.entities[ENTITY].components[engine_model::SHAPE],
        serde_json::to_value(engine.world.get::<Shape>(ENTITY).unwrap()).unwrap()
    );
    assert_eq!(
        encoded.entities[ENTITY].components[engine_model::BODY],
        serde_json::to_value(engine.world.get::<Body>(ENTITY).unwrap()).unwrap()
    );
    assert_eq!(engine.world.validate(), legacy(&engine.world));

    let bad_transforms = [
        Transform {
            translation: [100_001.0, -100_001.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        },
        Transform {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 2.0],
            scale: [0.0, 1001.0, 1.0],
        },
        Transform {
            translation: [f32::NAN, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
        Transform {
            translation: [f32::INFINITY, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
        Transform {
            translation: [f32::MAX, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    ];
    for bad in bad_transforms {
        let insert_err = engine.world.insert(ENTITY, bad.clone()).unwrap_err();
        let expected_insert =
            serde_json::to_string(&engine.world.registry.model.validate_component(
                engine_model::TRANSFORM,
                &serde_json::to_value(&bad).unwrap(),
            ))
            .unwrap();
        assert_eq!(insert_err, expected_insert);
        *engine.world.get_mut::<Transform>(ENTITY).unwrap() = bad;
        assert_eq!(engine.world.validate(), legacy(&engine.world));
    }
    *engine.world.get_mut::<Transform>(ENTITY).unwrap() = Transform::default();

    let bad_shapes = [
        Shape {
            kind: "invalid".into(),
            color: [0.5, 0.5, 0.5],
        },
        Shape {
            kind: "sphere".into(),
            color: [-0.1, 1.5, 0.5],
        },
        Shape {
            kind: "box".into(),
            color: [f32::NAN, 0.5, 0.5],
        },
        Shape {
            kind: "box".into(),
            color: [f32::MAX, 0.5, 0.5],
        },
    ];
    for bad in bad_shapes {
        let insert_err = engine.world.insert(ENTITY, bad.clone()).unwrap_err();
        let expected_insert = serde_json::to_string(
            &engine
                .world
                .registry
                .model
                .validate_component(engine_model::SHAPE, &serde_json::to_value(&bad).unwrap()),
        )
        .unwrap();
        assert_eq!(insert_err, expected_insert);
        *engine.world.get_mut::<Shape>(ENTITY).unwrap() = bad;
        assert_eq!(engine.world.validate(), legacy(&engine.world));
    }
    *engine.world.get_mut::<Shape>(ENTITY).unwrap() = Shape {
        kind: "box".into(),
        color: [0.5, 0.5, 0.5],
    };

    let bad_body = Body {
        kind: "kinematic".into(),
        solid: true,
    };
    let insert_err = engine.world.insert(ENTITY, bad_body.clone()).unwrap_err();
    let expected_insert = serde_json::to_string(&engine.world.registry.model.validate_component(
        engine_model::BODY,
        &serde_json::to_value(&bad_body).unwrap(),
    ))
    .unwrap();
    assert_eq!(insert_err, expected_insert);
    *engine.world.get_mut::<Body>(ENTITY).unwrap() = bad_body;
    assert_eq!(engine.world.validate(), legacy(&engine.world));
    *engine.world.get_mut::<Body>(ENTITY).unwrap() = Body {
        kind: "static".into(),
        solid: false,
    };

    // Removing a required sibling must produce identical missing_component diagnostics.
    engine.world.remove_component::<Transform>(ENTITY).unwrap();
    assert_eq!(engine.world.validate(), legacy(&engine.world));
    engine.world.insert(ENTITY, Transform::default()).unwrap();
    engine.world.validate().unwrap();
}

fn check_empty_overlay(world: &EngineWorld) -> Result<(), String> {
    record("overlay");
    assert!(world.validate_scene_overlay(&BTreeMap::new())?.is_empty());
    Ok(())
}

#[test]
fn full_step_reuses_only_one_projection_and_reruns_every_overlay_validator() {
    let mut builder = builder();
    builder.enable_restore_overlay_reuse();
    builder.add_restore_validator(check_empty_overlay);
    builder.add_restore_validator(check_empty_overlay);
    let mut engine = builder.build(source(), 0).unwrap();
    calls();
    for _ in 0..2 {
        engine.step(InputState::default()).unwrap();
        let observed = calls();
        let first = observed.iter().position(|c| *c == "overlay").unwrap();
        assert_eq!(
            &observed[first..first + 7],
            [
                "overlay",
                "validate_payload",
                "validate_later",
                "overlay",
                "encode_later",
                "validate_payload",
                "validate_later",
            ]
        );
    }
    // Standalone diagnostics and checkpoints always use current, complete data.
    engine
        .validate_restore_validator(engine.restore_validator_count() - 1)
        .unwrap();
    assert_eq!(
        calls(),
        [
            "overlay",
            "encode_later",
            "validate_payload",
            "validate_later"
        ]
    );
    assert_eq!(engine.checkpoint().unwrap().scene, source());
}

#[test]
fn ordinary_and_late_component_bindings_preserve_second_encode_failures() {
    for late in [false, true] {
        let mut builder = builder();
        if late {
            #[derive(Component, Clone, Serialize, Deserialize)]
            struct Extra {}
            builder.enable_restore_overlay_reuse();
            builder
                .register_component::<Extra>("test.extra@1", json!({}), |_| Ok(()))
                .unwrap();
        }
        builder.add_restore_validator(check_empty_overlay);
        let mut engine = builder.build(source(), 0).unwrap();
        calls();
        LATER_PROJECTIONS.with(|p| p.set((0, Some(2))));
        let error = engine.step(InputState::default()).unwrap_err();
        LATER_PROJECTIONS.with(|p| p.set((0, None)));
        assert_eq!(error, "later codec failed at selected projection");
        assert!(calls().ends_with(&["overlay", "encode_later"]));
    }
}

#[test]
fn overlay_replacements_do_not_inherit_withheld_live_values() {
    let mut builder = builder();
    builder.enable_restore_overlay_reuse();
    builder.add_restore_validator(|world| {
        let mut replacement = source().entities;
        replacement
            .get_mut(ENTITY)
            .unwrap()
            .components
            .get_mut(PAYLOAD)
            .unwrap()["number"] = json!(-1.);
        let errors = world.validate_scene_overlay(&replacement)?;
        assert!(format!("{errors:?}").contains("Payload number must be nonnegative"));
        Ok(())
    });
    let mut engine = builder.build(source(), 0).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.world.scene().unwrap(), source());
}

#[test]
fn unused_projection_is_cleared_when_restore_validation_fails() {
    let mut builder = builder();
    builder.enable_restore_overlay_reuse();
    builder.add_restore_validator(|world| {
        if world.tick() == 0 {
            Ok(())
        } else {
            Err("stop before overlay".into())
        }
    });
    let mut engine = builder.build(source(), 0).unwrap();
    assert_eq!(
        engine.step(InputState::default()).unwrap_err(),
        "stop before overlay"
    );
    calls();
    check_empty_overlay(&engine.world).unwrap();
    assert!(calls().contains(&"encode_later"));
}
