use engine_core::{EngineBuilder, InputState};
use engine_features::{sequence_targets::SequenceTargetRegistry, *};
use serde_json::json;

const TARGET: &str = "a5100000-0000-4000-8000-000000000002";
fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"a5100000-0000-4000-8000-000000000000","label":"Focused tween boundary","entities":{
        TARGET:{"label":"UI","components":{"engine.ui@1":{"text":"Animated"},"engine.ui_motion@1":{"offset":[0,0]}}}
    }})).unwrap()
}
fn request() -> TweenRequest {
    TweenRequest {
        target: SequenceTarget {
            entity_id: TARGET.into(),
            property: "ui.offset".into(),
            parameter: None,
        },
        end: SequenceValue::Vec2([20., 0.]),
        duration_ticks: 4,
        easing: SequenceEasing::Linear,
        conflict: TweenConflict::Reject,
        clock: TweenClock::Gameplay,
        scope: None,
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(UiPlugin)
        .unwrap()
        .add_plugin(PropertyTargetsPlugin)
        .unwrap()
        .add_plugin(TweenPlugin)
        .unwrap();
    b
}

#[test]
fn property_registration_has_no_playback_or_component_side_effects() {
    let mut b = EngineBuilder::new();
    let before = b.catalog();
    b.add_plugin(PropertyTargetsPlugin).unwrap();
    let catalog = b.catalog();
    assert_eq!(catalog["components"], before["components"]);
    assert_eq!(catalog["resources"], before["resources"]);
    assert_eq!(catalog["systems"], before["systems"]);
    b.add_plugin(PropertyTargetsPlugin).unwrap();
    assert_eq!(b.catalog(), catalog, "shared provider is idempotent");
    b.add_plugin(TweenPlugin).unwrap();
    assert_eq!(b.catalog()["systems"].as_array().unwrap().len(), 1);
    for name in [SEQUENCE, ANIMATION, AUDIO_SOURCE, RIG, PARTICLE_EMITTER, UI] {
        assert!(!b.model_registry().contains(name), "{name}");
    }
    assert!(
        b.clone().build(scene(), 7).is_err(),
        "adapters do not install UI types"
    );
    let mut source = scene();
    source.entities.get_mut(TARGET).unwrap().components = [(
        "engine.transform3d@1".into(),
        json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
    )]
    .into();
    let mut e = b.build(source, 7).unwrap();
    e = e
        .edited_candidate(|w| {
            let mut r = request();
            r.target.property = "transform.translation".into();
            r.end = SequenceValue::Vec3([4., 0., 0.]);
            start_tween(w, r)?;
            Ok(())
        })
        .unwrap();
    e.advance(4, InputState::default()).unwrap();
    assert_eq!(
        e.world()
            .get::<engine_core::Transform>(TARGET)
            .unwrap()
            .translation,
        [4., 0., 0.]
    );
}

#[test]
fn dependency_and_duplicate_errors_leave_builder_unchanged() {
    let mut b = EngineBuilder::new();
    let before = b.catalog();
    let error = b.add_plugin(TweenPlugin).err().unwrap();
    assert!(error.contains("PropertyTargetsPlugin"), "{error}");
    assert_eq!(b.catalog(), before);
    b.add_plugin(PropertyTargetsPlugin).unwrap();
    let before = b.catalog();
    assert!(
        b.add_plugin(TweenDomainsPlugin {
            domains: vec!["ui".into()]
        })
        .is_err()
    );
    assert_eq!(b.catalog(), before);
    b.add_plugin(TweenPlugin).unwrap();
    let before = b.catalog();
    assert!(b.add_plugin(TweenPlugin).is_err());
    assert!(b.add_plugin(FeaturesPlugin).is_err());
    assert!(b.add_plugin(FeaturesTypesPlugin).is_err());
    assert_eq!(b.catalog(), before);
    for types_only in [false, true] {
        let mut full = EngineBuilder::new();
        if types_only {
            full.add_plugin(FeaturesTypesPlugin).unwrap();
        } else {
            full.add_plugin(FeaturesPlugin).unwrap();
        }
        let before = full.catalog();
        full.add_plugin(PropertyTargetsPlugin).unwrap();
        assert!(full.add_plugin(TweenPlugin).is_err());
        assert_eq!(full.catalog(), before);
    }
}

#[test]
fn custom_registry_survives_selection_and_declared_aliases_conflict() {
    use sequence_targets::{SequenceTargetAdapter, SequenceTargetDescriptor, SequenceValueType};
    let mut b = EngineBuilder::new();
    b.add_plugin(UiPlugin).unwrap();
    let mut targets = SequenceTargetRegistry::builtin();
    targets
        .register(SequenceTargetAdapter::component::<ui_motion::UiMotion>(
            SequenceTargetDescriptor {
                property: "test.offset".into(),
                component: ui_motion::UI_MOTION.into(),
                write_paths: vec!["/offset".into()],
                value_types: vec![SequenceValueType::Vec2],
                parameter: false,
                bounds: Some([-4096., 4096.]),
                description: "Fixture alias".into(),
            },
            |v, _| Ok(SequenceValue::Vec2(v.offset)),
            |v, _, value| {
                let SequenceValue::Vec2(value) = value else {
                    return Err("Expected vec2".into());
                };
                v.offset = *value;
                Ok(())
            },
            ui_motion::validate_ui_motion,
            |_, _| Ok(()),
        ))
        .unwrap();
    targets.install(&mut b).unwrap();
    let descriptor = b.catalog()["extensions"].clone();
    b.add_plugin(PropertyTargetsPlugin).unwrap();
    assert_eq!(b.catalog()["extensions"], descriptor);
    b.add_plugin(TweenPlugin).unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    e = e
        .edited_candidate(|w| {
            start_tween(w, request())?;
            Ok(())
        })
        .unwrap();
    let before = e.checkpoint().unwrap();
    let mut alias = request();
    alias.target.property = "test.offset".into();
    assert!(
        e.edited_candidate(|w| {
            start_tween(w, alias)?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
}

#[test]
fn missing_targets_and_invalid_replacements_preserve_existing_ticket() {
    let mut e = builder().build(scene(), 7).unwrap();
    let mut ticket = None;
    e = e
        .edited_candidate(|w| {
            ticket = Some(start_tween(w, request())?);
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    for (property, end, message) in [
        (
            "unknown.property",
            SequenceValue::Vec2([1., 0.]),
            "Unregistered sequence target",
        ),
        (
            "camera.offset",
            SequenceValue::Vec3([1., 0., 0.]),
            "component is missing",
        ),
    ] {
        let mut r = request();
        r.target.property = property.into();
        r.end = end;
        let error = e
            .edited_candidate(|w| {
                start_tween(w, r)?;
                Ok(())
            })
            .err()
            .unwrap();
        assert!(error.contains(message), "{error}");
    }
    let mut r = request();
    r.conflict = TweenConflict::Replace;
    r.end = SequenceValue::Scalar(3.);
    assert!(
        e.edited_candidate(|w| {
            start_tween(w, r)?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
    assert!(tween_observation(e.world(), ticket.as_ref().unwrap()).is_some());
}

#[test]
fn restore_rejects_forged_samples_and_incompatible_composition() {
    let mut e = builder().build(scene(), 7).unwrap();
    e = e
        .edited_candidate(|w| {
            start_tween(w, request())?;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    let mut cp = before.clone();
    cp.resources.get_mut(RUNTIME_TWEENS).unwrap()["entries"]["1"]["elapsed_subticks"] = json!(2048);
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
    assert!(e.restored_candidate(cp).is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
    let mut full = EngineBuilder::new();
    full.add_plugin(FeaturesPlugin).unwrap();
    let full = full.build(scene(), 7).unwrap();
    assert!(e.restored_candidate(full.checkpoint().unwrap()).is_err());
}

#[test]
fn ui_registration_order_does_not_change_sampling() {
    let mut reversed = EngineBuilder::new();
    reversed
        .add_plugin(PropertyTargetsPlugin)
        .unwrap()
        .add_plugin(TweenPlugin)
        .unwrap()
        .add_plugin(UiPlugin)
        .unwrap();
    let mut a = builder().build(scene(), 7).unwrap();
    let mut b = reversed.build(scene(), 7).unwrap();
    for e in [&mut a, &mut b] {
        *e = e
            .edited_candidate(|w| {
                start_tween(w, request())?;
                Ok(())
            })
            .unwrap();
        e.advance(4, InputState::default()).unwrap();
        assert_eq!(
            e.world().get::<ui_motion::UiMotion>(TARGET).unwrap().offset,
            [20., 0.]
        );
    }
    assert_eq!(a.snapshot().unwrap().scene, b.snapshot().unwrap().scene);
}
