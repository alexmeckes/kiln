use engine_core::{Component, EngineBuilder, SystemDescriptor};
use engine_features::{FeaturesTypesPlugin, sequence_targets::*};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;

const ENTITY: &str = "92300000-0000-4000-8000-000000000001";
const CHILD: &str = "92300000-0000-4000-8000-000000000002";

fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"92300000-0000-4000-8000-000000000000","label":"Typed targets","entities":{
        ENTITY:{"label":"Animated visual","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.shape@1":{"kind":"box","color":[1,1,1]},
            "engine.surface@1":{"program":"a".repeat(64),"parameters":{"amount":0.5,"tint":[1,0,0]}},
            "engine.ui@1":{"color":[1,1,1,1]}
        }}
    }})).unwrap()
}
fn target(property: &str) -> SequenceTarget {
    SequenceTarget {
        entity_id: ENTITY.into(),
        property: property.into(),
        parameter: None,
    }
}

#[test]
fn target_contract_rejects_unknown_selectors_types_ranges_and_missing_overrides() {
    let registry = SequenceTargetRegistry::builtin();
    let source = scene();
    registry
        .validate_scene_target(
            &source,
            &target("transform.translation"),
            Some(&SequenceValue::Vec3([2., 3., 4.])),
        )
        .unwrap();
    assert!(
        registry
            .validate_scene_target(
                &source,
                &target("transform.translation"),
                Some(&SequenceValue::Scalar(2.))
            )
            .is_err()
    );
    assert!(
        registry
            .validate_scene_target(
                &source,
                &target("transform.scale"),
                Some(&SequenceValue::Vec3([-1.; 3]))
            )
            .is_err()
    );
    assert!(
        registry
            .validate_scene_target(&source, &target("arbitrary.pointer"), None)
            .is_err()
    );
    let mut shader = target("surface.parameter");
    shader.parameter = Some("amount".into());
    registry
        .validate_scene_target(&source, &shader, Some(&SequenceValue::Scalar(3.)))
        .unwrap();
    assert!(
        registry
            .validate_scene_target(&source, &shader, Some(&SequenceValue::Vec2([1.; 2])))
            .is_err()
    );
    shader.parameter = Some("undeclared".into());
    assert!(
        registry
            .validate_scene_target(&source, &shader, None)
            .is_err()
    );
    let inspection = registry.inspect_entity(&source, ENTITY);
    assert!(
        inspection
            .iter()
            .any(|row| row.target.property == "surface.parameter"
                && row.target.parameter.as_deref() == Some("tint")
                && row.value_type == Some(SequenceValueType::Vec3))
    );
}

#[test]
fn physical_rig_legacy_and_layout_owners_fail_with_actionable_diagnostics() {
    let registry = SequenceTargetRegistry::builtin();
    for (component, value, property, expected) in [
        (
            "engine.rigid_body2d@1",
            json!({}),
            "transform.translation",
            "Physical",
        ),
        ("engine.joint@1", json!({}), "transform.rotation", "Rig"),
        (
            "engine.animation@1",
            json!({"tracks":[{"property":"translation"}]}),
            "transform.translation",
            "Legacy",
        ),
        ("engine.ui_layout@1", json!({}), "ui.position", "layout"),
    ] {
        let mut source = scene();
        source
            .entities
            .get_mut(ENTITY)
            .unwrap()
            .components
            .insert(component.into(), value);
        assert!(
            registry
                .validate_scene_target(&source, &target(property), None)
                .unwrap_err()
                .contains(expected)
        );
        assert!(
            registry
                .inspect_entity(&source, ENTITY)
                .iter()
                .any(|row| row.target.property == property
                    && !row.available
                    && row.reason.is_some())
        );
    }
    let mut source = scene();
    let mut physical = source.entities[ENTITY].clone();
    physical.parent = Some(ENTITY.into());
    physical
        .components
        .insert("engine.rigid_body@1".into(), json!({}));
    source.entities.insert(CHILD.into(), physical);
    assert!(
        registry
            .validate_scene_target(&source, &target("transform.translation"), None)
            .unwrap_err()
            .contains("ancestor")
    );
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Custom {
    charge: f32,
    label: String,
}
fn validate_custom(value: &Custom) -> Result<(), String> {
    if value.charge.is_finite() && (0.0..=10.0).contains(&value.charge) {
        Ok(())
    } else {
        Err("Charge outside 0..10".into())
    }
}

#[test]
fn plugin_adapter_preserves_unrelated_fields_and_failed_writes_are_atomic() {
    let mut targets = SequenceTargetRegistry::builtin();
    targets
        .register(SequenceTargetAdapter::component::<Custom>(
            SequenceTargetDescriptor {
                property: "test.charge".into(),
                component: "test.custom@1".into(),
                write_paths: vec!["/charge".into()],
                value_types: vec![SequenceValueType::Scalar],
                parameter: false,
                bounds: Some([0., 10.]),
                description: "Charge in declared units".into(),
            },
            |custom, _| Ok(SequenceValue::Scalar(custom.charge)),
            |custom, _, value| {
                let SequenceValue::Scalar(value) = value else {
                    return Err("Scalar charge required".into());
                };
                custom.charge = *value;
                Ok(())
            },
            validate_custom,
            |_, _| Ok(()),
        ))
        .unwrap();
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Custom>(
            "test.custom@1",
            json!({"fields":{"charge":"number","label":"string"}}),
            validate_custom,
        )
        .unwrap();
    targets.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.targets"), |world, _| {
            let registry = world.extension::<SequenceTargetRegistry>().unwrap().clone();
            registry.write(world, &target("test.charge"), &SequenceValue::Scalar(3.))?;
            assert!(
                registry
                    .write(world, &target("test.charge"), &SequenceValue::Scalar(30.))
                    .is_err()
            );
            assert_eq!(world.get::<Custom>(ENTITY).unwrap().charge, 3.);
            assert_eq!(world.get::<Custom>(ENTITY).unwrap().label, "preserved");
            Ok(())
        })
        .unwrap();
    let mut source = scene();
    source.entities.get_mut(ENTITY).unwrap().components.insert(
        "test.custom@1".into(),
        json!({"charge":1.,"label":"preserved"}),
    );
    let engine = builder.clone().build(source.clone(), 1).unwrap();
    let restored = builder
        .restore_checkpoint(source, engine.checkpoint().unwrap())
        .unwrap();
    assert_eq!(
        restored
            .world()
            .extension::<SequenceTargetRegistry>()
            .unwrap()
            .read(restored.world(), &target("test.charge"))
            .unwrap(),
        SequenceValue::Scalar(3.)
    );
}

#[test]
fn quaternion_interpolation_keeps_shortest_arc_and_rejects_non_normalized_values() {
    let value = SequenceValue::Quaternion([0., 0., 0., 1.]);
    assert_eq!(
        value
            .interpolate(&SequenceValue::Quaternion([0., 0., 0., -1.]), 0.5)
            .unwrap(),
        value
    );
    assert!(SequenceValue::Quaternion([0.; 4]).validate().is_err());
    assert!(value.interpolate(&SequenceValue::Scalar(1.), 0.5).is_err());
    assert!(value.interpolate(&value, 1.5).is_err());
    let slightly_nonunit = SequenceValue::Quaternion([0., 0., 0., f32::from_bits(0x3f800001)]);
    assert_eq!(
        slightly_nonunit.interpolate(&value, 0.).unwrap(),
        slightly_nonunit
    );
    let start = SequenceValue::Scalar(100000.);
    let end = SequenceValue::Scalar(f32::from_bits(0x38000001));
    assert_eq!(start.interpolate(&end, 1.).unwrap(), end);
}

#[test]
fn declared_aliases_and_parent_paths_conflict_but_disjoint_fields_and_parameters_do_not() {
    let mut registry = SequenceTargetRegistry::builtin();
    for (property, path) in [
        ("test.alias", "/translation"),
        ("test.axis", "/translation/0"),
    ] {
        registry
            .register(SequenceTargetAdapter::component::<engine_core::Transform>(
                SequenceTargetDescriptor {
                    property: property.into(),
                    component: "engine.transform3d@1".into(),
                    write_paths: vec![path.into()],
                    value_types: vec![SequenceValueType::Vec3],
                    parameter: false,
                    bounds: Some([-100000., 100000.]),
                    description: "Declared alias".into(),
                },
                |value, _| Ok(SequenceValue::Vec3(value.translation)),
                |_, _, _| Ok(()),
                |_| Ok(()),
                |_, _| Ok(()),
            ))
            .unwrap();
    }
    assert!(
        registry
            .conflicts(&target("test.alias"), &target("transform.translation"))
            .unwrap()
    );
    assert!(
        registry
            .conflicts(&target("test.axis"), &target("transform.translation"))
            .unwrap()
    );
    assert!(
        !registry
            .conflicts(&target("ui.position"), &target("ui.size"))
            .unwrap()
    );
    assert!(
        !registry
            .conflicts(&target("material.color"), &target("shape.color"))
            .unwrap()
    );
    let parameter = |name: &str| SequenceTarget {
        parameter: Some(name.into()),
        ..target("surface.parameter")
    };
    assert!(
        !registry
            .conflicts(&parameter("a/b"), &parameter("a~1b"))
            .unwrap()
    );
    assert!(
        registry
            .conflicts(&parameter("a/b"), &parameter("a/b"))
            .unwrap()
    );
    let different_entity = SequenceTarget {
        entity_id: CHILD.into(),
        ..target("test.alias")
    };
    assert!(
        !registry
            .conflicts(&different_entity, &target("transform.translation"))
            .unwrap()
    );
    // Plugin aliases inherit engine authorities even when their own callback
    // supplies no additional ownership checks. Both complete and subfield
    // declarations collide with the legacy writer's complete translation.
    for (component, value, expected) in [
        (
            "engine.body@1",
            json!({"kind":"dynamic","solid":true}),
            "Physical",
        ),
        ("engine.joint@1", json!({}), "Rig"),
        (
            "engine.animation@1",
            json!({"tracks":[{"property":"translation"}]}),
            "Legacy",
        ),
    ] {
        let mut source = scene();
        source
            .entities
            .get_mut(ENTITY)
            .unwrap()
            .components
            .insert(component.into(), value);
        for property in ["test.alias", "test.axis"] {
            assert!(
                registry
                    .validate_scene_target(&source, &target(property), None)
                    .unwrap_err()
                    .contains(expected)
            );
        }
    }
    registry
        .register(
            SequenceTargetAdapter::component::<engine_features::UiElement>(
                SequenceTargetDescriptor {
                    property: "test.rectangle".into(),
                    component: "engine.ui@1".into(),
                    write_paths: vec!["/rect".into()],
                    value_types: vec![SequenceValueType::Vec4],
                    parameter: false,
                    bounds: None,
                    description: "Whole rectangle alias".into(),
                },
                |value, _| Ok(SequenceValue::Vec4(value.rect)),
                |_, _, _| Ok(()),
                engine_features::validate_ui,
                |_, _| Ok(()),
            ),
        )
        .unwrap();
    let mut responsive = scene();
    responsive
        .entities
        .get_mut(ENTITY)
        .unwrap()
        .components
        .insert("engine.ui_layout@1".into(), json!({}));
    assert!(
        registry
            .validate_scene_target(&responsive, &target("test.rectangle"), None)
            .unwrap_err()
            .contains("layout")
    );
    assert!(
        registry
            .conflicts(&target("test.rectangle"), &target("ui.position"))
            .unwrap()
    );
    let mut builder = EngineBuilder::new();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let track = |property: &str| {
        json!({
            "target":target(property),
            "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}}]
        })
    };
    let sequence = |tracks: serde_json::Value| json!({"duration_ticks":10,"tracks":tracks});
    let mut same_owner = scene();
    same_owner
        .entities
        .get_mut(ENTITY)
        .unwrap()
        .components
        .insert(
            engine_features::sequence::SEQUENCE.into(),
            sequence(json!([track("test.alias"), track("transform.translation")])),
        );
    assert!(
        same_owner
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|error| error.code == "sequence_ownership")
    );
    let mut different_owner = scene();
    different_owner
        .entities
        .get_mut(ENTITY)
        .unwrap()
        .components
        .insert(
            engine_features::sequence::SEQUENCE.into(),
            sequence(json!([track("test.alias")])),
        );
    different_owner.entities.insert(
        CHILD.into(),
        engine_model::EntityDef {
            label: "Second owner".into(),
            parent: None,
            components: std::collections::BTreeMap::from([(
                engine_features::sequence::SEQUENCE.into(),
                sequence(json!([track("transform.translation")])),
            )]),
        },
    );
    assert!(
        different_owner
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|error| error.code == "sequence_ownership")
    );
}
