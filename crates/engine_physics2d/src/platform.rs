//! Explicit character-platform policy on ordinary solid 2D box colliders.
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d};
use engine_core::{Component, EngineBuilder, Transform};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CHARACTER_PLATFORM2D: &str = "engine.character_platform2d@1";

/// Opt into character support motion and, optionally, top-only character queries.
/// The Rapier collider stays solid for dynamic bodies, sensors and ray queries.
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterPlatform2d {
    pub one_way: bool,
    /// Explicit opt-in for solid rotating supports. One-way tops remain upright.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rotating: bool,
}

pub(crate) fn validate_geometry(
    body: &RigidBody2d,
    collider: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    if !matches!(body.kind, BodyKind2d::Fixed | BodyKind2d::Kinematic)
        || !body.lock_rotation
        || body.angular_velocity != 0.
        || !body
            .velocity
            .iter()
            .all(|value| crate::types::bounded(*value, -100., 100.))
        || collider.shape != ColliderShape2d::Box
        || collider.sensor
    {
        return Err("2D character platforms require a rotation-locked fixed or velocity-kinematic body, translation velocity within +/-100 m/s per axis, zero angular velocity and a nonsensor box collider".into());
    }
    let up = glam::Quat::from_array(transform.rotation) * glam::Vec3::Y;
    if (up - glam::Vec3::Y).length_squared() > 1e-8 {
        return Err(
            "2D character platforms must remain world-upright; rotation is unsupported".into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_motion(
    policy: &CharacterPlatform2d,
    body: &RigidBody2d,
    collider: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    if !policy.rotating {
        return validate_geometry(body, collider, transform);
    }
    if policy.one_way
        || !matches!(body.kind, BodyKind2d::Fixed | BodyKind2d::Kinematic)
        || collider.shape != ColliderShape2d::Box
        || collider.sensor
        || !crate::types::bounded(body.angular_velocity, -6., 6.)
        || !body
            .velocity
            .iter()
            .all(|v| crate::types::bounded(*v, -100., 100.))
        || glam::Vec2::from_array(body.velocity).length()
            + body.angular_velocity.abs()
                * glam::Vec2::new(transform.scale[0], transform.scale[1]).length()
                * 0.5
            > 100.
    {
        return Err("Rotating character platforms require solid fixed/kinematic boxes, no one-way policy, angular velocity within +/-6 rad/s and surface speed at most100 m/s".into());
    }
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterPlatform2d>(CHARACTER_PLATFORM2D, json!({
        "requires":[crate::RIGID_BODY2D, crate::COLLIDER2D, "engine.transform3d@1"],
        "description":"Opt-in translating support for character controllers. Requires a world-upright, rotation-locked fixed or velocity-kinematic nonsensor box with velocity within +/-100 m/s per axis; cannot share an entity with tiles or characters. One-way affects only character movement queries; ordinary dynamics and raycasts see a solid collider. Reconcile edits before physics2d.step.",
        "fields":{"one_way":{"type":"boolean","default":false},"rotating":{"type":"boolean","default":false,"description":"Opt into solid rotating support; no one-way mode. Max angular speed6rad/s and surface speed100m/s."}}
    }), |p| if p.rotating && p.one_way { Err("Rotating supports cannot be one-way".into()) } else { Ok(()) })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CHARACTER_CONTROLLER2D, CHARACTER_MOTOR2D, COLLIDER2D, RIGID_BODY2D, TILE_COLLIDER2D,
    };
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const PLATFORM: &str = "a2d00000-0000-4000-8000-000000000051";
    const PARENT: &str = "a2d00000-0000-4000-8000-000000000052";
    const TRANSFORM: &str = "engine.transform3d@1";

    fn scene(kind: BodyKind2d) -> Scene {
        Scene {
            schema_version: 1,
            id: "a2d00000-0000-4000-8000-000000000050".into(),
            label: "Platform contract".into(),
            entities: BTreeMap::from([(
                PLATFORM.into(),
                EntityDef {
                    label: "Platform".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            TRANSFORM.into(),
                            json!(Transform {
                                scale: [4., 0.5, 1.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind,
                                lock_rotation: true,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                        (CHARACTER_PLATFORM2D.into(), json!({})),
                    ]),
                },
            )]),
        }
    }

    #[test]
    fn fixed_and_translating_kinematic_platforms_accept_composed_upright_parents() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::Physics2dTypesPlugin).unwrap();
        let default: CharacterPlatform2d = serde_json::from_value(json!({})).unwrap();
        assert!(!default.one_way);
        for kind in [BodyKind2d::Fixed, BodyKind2d::Kinematic] {
            let mut source = scene(kind);
            if kind == BodyKind2d::Kinematic {
                source
                    .entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap()["velocity"] = json!([2., -1.]);
            }
            assert!(
                source
                    .validate_with_registry(builder.model_registry())
                    .is_empty()
            );
            source.entities.get_mut(PLATFORM).unwrap().parent = Some(PARENT.into());
            source
                .entities
                .get_mut(PLATFORM)
                .unwrap()
                .components
                .get_mut(TRANSFORM)
                .unwrap()["rotation"] = json!(glam::Quat::from_rotation_z(-0.2).to_array());
            source.entities.insert(
                PARENT.into(),
                EntityDef {
                    label: "Nonphysical parent".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        TRANSFORM.into(),
                        json!(Transform {
                            translation: [2., 3., 4.],
                            scale: [2., 2., 1.],
                            rotation: glam::Quat::from_rotation_z(0.2).to_array(),
                        }),
                    )]),
                },
            );
            assert!(
                source
                    .validate_with_registry(builder.model_registry())
                    .is_empty()
            );
            source
                .entities
                .get_mut(PLATFORM)
                .unwrap()
                .components
                .get_mut(TRANSFORM)
                .unwrap()["rotation"] = json!([0., 0., 0., 1.]);
            assert!(
                !source
                    .validate_with_registry(builder.model_registry())
                    .is_empty()
            );
        }
    }

    #[test]
    fn unsupported_platform_authority_and_unknown_fields_are_rejected() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::Physics2dTypesPlugin).unwrap();
        let mutations: [fn(&mut Scene); 10] = [
            |s| {
                let body = s
                    .entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap();
                body["kind"] = json!("kinematic");
                body["velocity"] = json!([100.01, 0.]);
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap()["kind"] = json!("dynamic")
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap()["lock_rotation"] = json!(false)
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap()["angular_velocity"] = json!(0.5)
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["sensor"] = json!(true)
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["shape"] = json!("circle");
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(TRANSFORM)
                    .unwrap()["scale"] = json!([1., 1., 1.]);
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .remove(RIGID_BODY2D);
            },
            |s| {
                s.entities.get_mut(PLATFORM).unwrap().components.insert(
                    TILE_COLLIDER2D.into(),
                    json!({"size":[1,1],"cell_size":[1.,1.],"cells":[true]}),
                );
            },
            |s| {
                let components = &mut s.entities.get_mut(PLATFORM).unwrap().components;
                components.insert(CHARACTER_CONTROLLER2D.into(), json!({}));
                components.insert(CHARACTER_MOTOR2D.into(), json!({}));
                components.get_mut(RIGID_BODY2D).unwrap()["kind"] = json!("kinematic");
                components.get_mut(COLLIDER2D).unwrap()["shape"] = json!("capsule");
                components.get_mut(TRANSFORM).unwrap()["scale"] = json!([1., 2., 1.]);
            },
            |s| {
                s.entities
                    .get_mut(PLATFORM)
                    .unwrap()
                    .components
                    .get_mut(CHARACTER_PLATFORM2D)
                    .unwrap()["unexpected"] = json!(true)
            },
        ];
        for mutate in mutations {
            let mut source = scene(BodyKind2d::Fixed);
            mutate(&mut source);
            assert!(
                !source
                    .validate_with_registry(builder.model_registry())
                    .is_empty()
            );
        }
    }
}
