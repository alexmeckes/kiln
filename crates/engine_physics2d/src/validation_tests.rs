use super::*;
use crate::*;
use engine_model::EntityDef;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[path = "validation_owned_reference.rs"]
mod owned_reference;

fn id(index: usize) -> String {
    format!("d6f00000-0000-4000-8000-{index:012x}")
}

fn body() -> EntityDef {
    EntityDef {
        label: "Validation differential".into(),
        parent: None,
        components: BTreeMap::from([
            (TRANSFORM.into(), json!(Transform::default())),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: BodyKind2d::Kinematic,
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (COLLIDER2D.into(), json!(Collider2d::default())),
        ]),
    }
}

fn fixture() -> Scene {
    Scene {
        schema_version: 1,
        id: id(1000),
        label: "Owned and borrowed scene validation".into(),
        entities: BTreeMap::from([(id(1), body())]),
    }
}

fn check(source: &Scene) -> Vec<Diagnostic> {
    let actual = scene(source);
    assert_eq!(actual, owned_reference::scene(source));
    actual
}

#[test]
fn owned_and_borrowed_valid_geometry_and_controller_domains_agree() {
    for collider in [
        json!({}),
        json!({"shape":"circle"}),
        json!({"shape":"capsule"}),
        json!({"shape":"polygon","vertices":[[-0.5,-0.5],[0.5,-0.5],[0.,0.5]]}),
        json!({"shape":"compound","parts":[{"shape":{"kind":"circle","diameter":1.}}]}),
    ] {
        let mut source = fixture();
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .insert(COLLIDER2D.into(), collider);
        assert!(check(&source).is_empty());
    }
    for domain in ["top_down", "character", "platform", "tiles"] {
        let mut source = fixture();
        let components = &mut source.entities.get_mut(&id(1)).unwrap().components;
        match domain {
            "top_down" => {
                components.insert(COLLIDER2D.into(), json!({"shape":"circle"}));
                components.insert(TOP_DOWN_CONTROLLER2D.into(), json!({}));
                components.insert(TOP_DOWN_MOTOR2D.into(), json!({}));
            }
            "character" => {
                components.insert(COLLIDER2D.into(), json!({"shape":"capsule"}));
                components.insert(CHARACTER_CONTROLLER2D.into(), json!({}));
                components.insert(CHARACTER_MOTOR2D.into(), json!({}));
            }
            "platform" => {
                components.insert(CHARACTER_PLATFORM2D.into(), json!({}));
            }
            _ => {
                components.insert(RIGID_BODY2D.into(), json!({"kind":"fixed"}));
                components.insert(
                    TILE_COLLIDER2D.into(),
                    json!({"size":[1,1],"cell_size":[1.,1.],"cells":[true]}),
                );
            }
        }
        assert!(check(&source).is_empty(), "{domain}");
    }
}

#[test]
fn owned_and_borrowed_malformed_and_default_values_keep_exact_errors() {
    for component in [
        TRANSFORM,
        COLLIDER2D,
        RIGID_BODY2D,
        TOP_DOWN_CONTROLLER2D,
        TOP_DOWN_MOTOR2D,
        CHARACTER_PLATFORM2D,
        CHARACTER_CONTROLLER2D,
        TILE_COLLIDER2D,
    ] {
        for value in [
            Value::Null,
            json!(true),
            json!("wrong"),
            json!([true]),
            json!({"unknown":true}),
            json!({}),
            json!([]),
        ] {
            let mut source = fixture();
            let components = &mut source.entities.get_mut(&id(1)).unwrap().components;
            // Reach optional decoders before their geometry checks can fail.
            if matches!(component, TOP_DOWN_CONTROLLER2D | TOP_DOWN_MOTOR2D) {
                components.insert(COLLIDER2D.into(), json!({"shape":"circle"}));
                components.insert(TOP_DOWN_CONTROLLER2D.into(), json!({}));
                components.insert(TOP_DOWN_MOTOR2D.into(), json!({}));
            }
            if component == CHARACTER_CONTROLLER2D {
                components.insert(COLLIDER2D.into(), json!({"shape":"capsule"}));
                components.insert(CHARACTER_MOTOR2D.into(), json!({}));
            }
            components.insert(component.into(), value);
            check(&source);
        }
    }
    for component in [TRANSFORM, COLLIDER2D] {
        let mut source = fixture();
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .remove(component);
        assert!(!check(&source).is_empty());
    }
}

#[test]
fn owned_and_borrowed_nested_receipt_errors_and_numeric_forms_agree() {
    for value in [
        json!({"receipt":{"tick":"wrong"}}),
        json!({"receipt":{"tick":-1}}),
        json!({"receipt":{"tick":9007199254740992_u64}}),
        json!({"desired_velocity":["fast",0]}),
        json!({"intent_mode":"unknown"}),
    ] {
        let mut source = fixture();
        let components = &mut source.entities.get_mut(&id(1)).unwrap().components;
        components.insert(COLLIDER2D.into(), json!({"shape":"circle"}));
        components.insert(TOP_DOWN_CONTROLLER2D.into(), json!({}));
        components.insert(TOP_DOWN_MOTOR2D.into(), value);
        assert!(!check(&source).is_empty());
    }
    for value in [
        json!(0),
        json!(0.),
        json!(-0.),
        json!(4294967295_u64),
        json!(4294967296_u64),
        json!(-1),
        json!(1.5),
    ] {
        let mut source = fixture();
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .get_mut(COLLIDER2D)
            .unwrap()["memberships"] = value;
        check(&source);
    }

    fn decode_errors<T: DeserializeOwned + std::fmt::Debug>(value: &Value) {
        let owned = serde_json::from_value::<T>(value.clone()).unwrap_err();
        let borrowed = T::deserialize(value).unwrap_err();
        assert_eq!(owned.to_string(), borrowed.to_string());
    }
    // Use a direct bit comparison: PartialEq would merge signed zeros.
    for spelling in ["0", "0.0", "-0.0"] {
        let value: Value =
            serde_json::from_str(&format!("{{\"velocity\":[{spelling},0]}}")).unwrap();
        let owned: RigidBody2d = serde_json::from_value(value.clone()).unwrap();
        let borrowed = RigidBody2d::deserialize(&value).unwrap();
        assert_eq!(owned.velocity[0].to_bits(), borrowed.velocity[0].to_bits());
    }
    decode_errors::<RigidBody2d>(&json!({"velocity":["fast",0]}));
    decode_errors::<Collider2d>(&json!({"memberships":4294967296_u64}));
    decode_errors::<TopDownMotor2d>(&json!({"receipt":{"tick":-1}}));
}

#[test]
fn owned_and_borrowed_hierarchy_failures_preserve_order_and_later_calls() {
    for failure in ["missing", "cycle", "physical", "malformed", "tilt", "scale"] {
        let mut source = fixture();
        let mut anchor = EntityDef {
            label: "Anchor".into(),
            parent: None,
            components: BTreeMap::from([(TRANSFORM.into(), json!(Transform::default()))]),
        };
        match failure {
            "missing" => {}
            "cycle" => anchor.parent = Some(id(1)),
            "physical" => {
                anchor.components.insert(RIGID_BODY2D.into(), json!({}));
            }
            "malformed" => {
                anchor
                    .components
                    .insert(TRANSFORM.into(), json!({"translation":"wrong"}));
            }
            "tilt" => {
                anchor.components.get_mut(TRANSFORM).unwrap()["rotation"] =
                    json!(glam::Quat::from_rotation_x(0.2).to_array())
            }
            _ => anchor.components.get_mut(TRANSFORM).unwrap()["scale"] = json!([2., 1., 1.]),
        }
        if failure != "missing" {
            source.entities.insert(id(0), anchor);
        }
        source.entities.get_mut(&id(1)).unwrap().parent = Some(id(0));
        source.entities.insert(id(2), body());
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .insert(COLLIDER2D.into(), Value::Null);
        let errors = check(&source);
        assert!(errors.len() >= 2, "{failure}: {errors:?}");
        source.entities.get_mut(&id(1)).unwrap().parent = None;
        source.entities.remove(&id(0));
        assert_eq!(check(&source).len(), 1);
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .insert(COLLIDER2D.into(), json!({}));
        assert!(check(&source).is_empty());
    }
}
