use crate::{COLLIDER2D, Collider2d, MAX_BODIES2D, RIGID_BODY2D, geometry};
use engine_core::Transform;
use engine_model::{Diagnostic, Scene, ValidationContext};
use glam::{Mat4, Quat, Vec3};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::BTreeSet;

const TRANSFORM: &str = "engine.transform3d@1";
const PHYSICAL: [&str; 3] = [RIGID_BODY2D, "engine.rigid_body@1", "engine.body@1"];

/// Cross-component checks are registered with the model, so authoring and every
/// runtime validation call enforce the same ownership contract. Built-in types
/// borrow withheld live components directly during internal runtime validation
/// and decode immutable JSON directly otherwise.
pub(crate) fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    scene_inner(context.scene(), Some(context))
}

#[cfg(test)]
pub(crate) fn scene(scene: &Scene) -> Vec<Diagnostic> {
    scene_inner(scene, None)
}

fn scene_inner(scene: &Scene, context: Option<&ValidationContext<'_>>) -> Vec<Diagnostic> {
    let has_any = |name: &str| context.is_none_or(|ctx| ctx.has_component(name));
    let has_rigid_2d = has_any(RIGID_BODY2D);
    let has_collider_2d = has_any(COLLIDER2D);
    let has_tile = has_any(crate::TILE_COLLIDER2D);
    let has_char = has_any(crate::CHARACTER_CONTROLLER2D);
    let has_char_motor = has_any(crate::CHARACTER_MOTOR2D);
    let has_platform = has_any(crate::CHARACTER_PLATFORM2D);
    let has_top_down = has_any(crate::TOP_DOWN_CONTROLLER2D);
    let has_top_down_motor = has_any(crate::TOP_DOWN_MOTOR2D);
    if !has_rigid_2d
        && !has_collider_2d
        && !has_tile
        && !has_char
        && !has_char_motor
        && !has_platform
        && !has_top_down
        && !has_top_down_motor
    {
        return Vec::new();
    }
    let has_other_physical = has_any(PHYSICAL[1]) || has_any(PHYSICAL[2]);
    let has_3d_collider = has_any("engine.collider@1");
    let has_joint = has_any("engine.joint@1");
    let has_animation = has_any("engine.animation@1");
    let has_nav = has_any(crate::NAVIGATION_AGENT2D);

    let mut count = 0usize;
    let mut characters = 0usize;
    let mut top_down_count = 0usize;
    let mut tile_cells = 0usize;
    let mut entity_errors = Vec::new();

    for (id, entity) in &scene.entities {
        let is_2d = has_rigid_2d && entity.components.contains_key(RIGID_BODY2D);
        if is_2d {
            count += 1;
        }
        let tile_val = if has_tile {
            entity.components.get(crate::TILE_COLLIDER2D)
        } else {
            None
        };
        if let Some(value) = tile_val {
            if let Some(live) = context.and_then(|ctx| {
                ctx.runtime_component::<crate::TileCollider2d>(id, crate::TILE_COLLIDER2D)
            }) {
                tile_cells += live.cells.len();
            } else if let Some(cells) = value.get("cells").and_then(|v| v.as_array()) {
                tile_cells += cells.len();
            }
        }
        let character = if has_char {
            entity.components.get(crate::CHARACTER_CONTROLLER2D)
        } else {
            None
        };
        if character.is_some() {
            characters += 1;
        }
        let motor = if has_char_motor {
            entity.components.get(crate::CHARACTER_MOTOR2D)
        } else {
            None
        };
        let platform_val = if has_platform {
            entity.components.get(crate::CHARACTER_PLATFORM2D)
        } else {
            None
        };
        let top_down_val = if has_top_down {
            entity.components.get(crate::TOP_DOWN_CONTROLLER2D)
        } else {
            None
        };
        if top_down_val.is_some() {
            top_down_count += 1;
        }
        let top_down_motor_val = if has_top_down_motor {
            entity.components.get(crate::TOP_DOWN_MOTOR2D)
        } else {
            None
        };
        let has_2d_dependent = (has_collider_2d && entity.components.contains_key(COLLIDER2D))
            || tile_val.is_some()
            || character.is_some()
            || motor.is_some()
            || platform_val.is_some()
            || top_down_val.is_some()
            || top_down_motor_val.is_some();
        if has_2d_dependent && !is_2d {
            entity_errors.push(Diagnostic::new(
                "physics2d_components",
                format!("/entities/{id}/components"),
                "2D collider requires a 2D rigid body",
            ));
        }
        let is_other_physical = has_other_physical
            && PHYSICAL[1..]
                .iter()
                .any(|name| entity.components.contains_key(*name));
        if !is_2d && !is_other_physical {
            continue;
        }
        let result: Result<(), String> = (|| {
            if is_2d {
                if is_other_physical
                    || (has_3d_collider && entity.components.contains_key("engine.collider@1"))
                    || (has_joint && entity.components.contains_key("engine.joint@1"))
                {
                    return Err("2D bodies cannot share transform authority with 3D/legacy physics or rig joints".into());
                }
                if has_animation
                    && entity
                        .components
                        .get("engine.animation@1")
                        .and_then(|v| v.get("tracks"))
                        .and_then(|v| v.as_array())
                        .is_some_and(|tracks| {
                            tracks.iter().any(|t| {
                                matches!(
                                    t.get("property").and_then(|p| p.as_str()),
                                    Some("translation" | "rotation" | "scale")
                                )
                            })
                        })
                {
                    return Err(
                        "2D body transforms cannot also be driven by timeline animation".into(),
                    );
                }
            }
            let parent_matrix = if let Some(first_parent) = entity.parent.as_deref() {
                let mut parent = Some(first_parent);
                let mut seen = BTreeSet::new();
                let mut ancestry = Vec::new();
                while let Some(parent_id) = parent {
                    if !seen.insert(parent_id) {
                        return Err("Cyclic physics ancestry".into());
                    }
                    let ancestor = scene
                        .entities
                        .get(parent_id)
                        .ok_or("Missing physics ancestor")?;
                    let ancestor_is_2d =
                        has_rigid_2d && ancestor.components.contains_key(RIGID_BODY2D);
                    let ancestor_physical = ancestor_is_2d
                        || (has_other_physical
                            && PHYSICAL[1..]
                                .iter()
                                .any(|name| ancestor.components.contains_key(*name)));
                    if ancestor_physical && (is_2d || ancestor_is_2d) {
                        return Err("2D bodies cannot have physical ancestors or physical 3D descendants; use nonphysical anchors".into());
                    }
                    if is_2d && let Some(value) = ancestor.components.get(TRANSFORM) {
                        let transform = if let Some(live) = context.and_then(|ctx| {
                            ctx.runtime_component::<Transform>(parent_id, TRANSFORM)
                        }) {
                            Cow::Borrowed(live)
                        } else {
                            Cow::Owned(Transform::deserialize(value).map_err(|e| e.to_string())?)
                        };
                        geometry::validate_transform(&transform)?;
                        ancestry.push(transform.into_owned());
                    }
                    parent = ancestor.parent.as_deref();
                }
                if !is_2d {
                    return Ok(());
                }
                let mut matrix = Mat4::IDENTITY;
                for transform in ancestry.iter().rev() {
                    matrix *= Mat4::from_scale_rotation_translation(
                        Vec3::from_array(transform.scale),
                        Quat::from_array(transform.rotation),
                        Vec3::from_array(transform.translation),
                    );
                }
                geometry::validate_parent(matrix)?;
                Some(matrix.to_cols_array_2d())
            } else {
                if !is_2d {
                    return Ok(());
                }
                None
            };
            let local = if let Some(live) =
                context.and_then(|ctx| ctx.runtime_component::<Transform>(id, TRANSFORM))
            {
                Cow::Borrowed(live)
            } else {
                Cow::Owned(
                    Transform::deserialize(
                        entity
                            .components
                            .get(TRANSFORM)
                            .ok_or("2D body requires transform")?,
                    )
                    .map_err(|e| e.to_string())?,
                )
            };
            let collider = if let Some(live) =
                context.and_then(|ctx| ctx.runtime_component::<Collider2d>(id, COLLIDER2D))
            {
                Cow::Borrowed(live)
            } else {
                Cow::Owned(
                    Collider2d::deserialize(
                        entity
                            .components
                            .get(COLLIDER2D)
                            .ok_or("2D body requires collider")?,
                    )
                    .map_err(|e| e.to_string())?,
                )
            };
            let pose: Cow<'_, Transform> = if parent_matrix.is_some() {
                Cow::Owned(geometry::world_transform(&local, parent_matrix)?)
            } else {
                geometry::validate_transform(&local)?;
                local
            };
            geometry::validate_shape(&collider, &pose)?;
            let body = if let Some(live) = context
                .and_then(|ctx| ctx.runtime_component::<crate::RigidBody2d>(id, RIGID_BODY2D))
            {
                Cow::Borrowed(live)
            } else {
                Cow::Owned(
                    crate::RigidBody2d::deserialize(&entity.components[RIGID_BODY2D])
                        .map_err(|e| e.to_string())?,
                )
            };
            if let Some(value) = tile_val {
                let tile = if let Some(live) = context.and_then(|ctx| {
                    ctx.runtime_component::<crate::TileCollider2d>(id, crate::TILE_COLLIDER2D)
                }) {
                    Cow::Borrowed(live)
                } else {
                    Cow::Owned(
                        crate::TileCollider2d::deserialize(value).map_err(|e| e.to_string())?,
                    )
                };
                crate::tiles::validate_geometry(&tile, &body, &collider, &pose)?;
            }
            let top_down: Option<Cow<'_, crate::TopDownController2d>> =
                if let Some(value) = top_down_val {
                    if let Some(live) = context.and_then(|ctx| {
                        ctx.runtime_component::<crate::TopDownController2d>(
                            id,
                            crate::TOP_DOWN_CONTROLLER2D,
                        )
                    }) {
                        Some(Cow::Borrowed(live))
                    } else {
                        Some(Cow::Owned(
                            crate::TopDownController2d::deserialize(value)
                                .map_err(|error| error.to_string())?,
                        ))
                    }
                } else {
                    None
                };
            let has_top_down_motor = if let Some(value) = top_down_motor_val {
                if context
                    .and_then(|ctx| {
                        ctx.runtime_component::<crate::TopDownMotor2d>(id, crate::TOP_DOWN_MOTOR2D)
                    })
                    .is_none()
                {
                    let _ = crate::TopDownMotor2d::deserialize(value)
                        .map_err(|error| error.to_string())?;
                }
                true
            } else {
                false
            };
            crate::top_down::validate_membership_flags(
                top_down.is_some(),
                has_top_down_motor,
                character.is_some()
                    || motor.is_some()
                    || platform_val.is_some()
                    || tile_val.is_some(),
            )?;
            if let Some(config) = top_down.as_deref() {
                crate::top_down::validate_geometry(config, &body, &collider, &pose)?;
                if has_nav && entity.components.contains_key(crate::NAVIGATION_AGENT2D) {
                    engine_features::validate_navigation_profile2d(
                        &engine_features::NavigationProfile2d {
                            radius: pose.scale[0] * 0.5,
                            skin_width: config.skin_width,
                        },
                    )?;
                }
            }
            if let Some(value) = platform_val {
                if tile_val.is_some() || character.is_some() || motor.is_some() {
                    return Err(
                        "2D character platforms cannot share an entity with tiles or characters"
                            .into(),
                    );
                }
                let policy = if let Some(live) = context.and_then(|ctx| {
                    ctx.runtime_component::<crate::CharacterPlatform2d>(
                        id,
                        crate::CHARACTER_PLATFORM2D,
                    )
                }) {
                    Cow::Borrowed(live)
                } else {
                    Cow::Owned(
                        crate::CharacterPlatform2d::deserialize(value)
                            .map_err(|e| e.to_string())?,
                    )
                };
                crate::platform::validate_motion(&policy, &body, &collider, &pose)?;
            }
            if character.is_some() != motor.is_some() {
                return Err("2D character controller and motor require each other".into());
            }
            if let Some(value) = character {
                let config = if let Some(live) = context.and_then(|ctx| {
                    ctx.runtime_component::<crate::CharacterController2d>(
                        id,
                        crate::CHARACTER_CONTROLLER2D,
                    )
                }) {
                    Cow::Borrowed(live)
                } else {
                    Cow::Owned(
                        crate::CharacterController2d::deserialize(value)
                            .map_err(|e| e.to_string())?,
                    )
                };
                crate::character::validate_geometry(&config, &body, &collider, &pose)?;
            }
            Ok(())
        })();
        if let Err(message) = result {
            entity_errors.push(Diagnostic::new(
                "physics2d_authority",
                format!("/entities/{id}/components"),
                message,
            ));
        }
    }
    let mut errors = Vec::new();
    if count > MAX_BODIES2D {
        errors.push(Diagnostic::new(
            "physics2d_capacity",
            "/entities",
            format!("At most {MAX_BODIES2D} 2D bodies are supported"),
        ));
    }
    if characters > crate::MAX_CHARACTERS2D
        || top_down_count > crate::MAX_TOP_DOWN_MOTORS2D
        || tile_cells > crate::MAX_SCENE_TILE_CELLS2D
    {
        errors.push(Diagnostic::new(
            "physics2d_capacity",
            "/entities",
            "At most 64 platformer characters, 64 top-down motors and 16384 tile cells per scene",
        ));
    }
    if errors.is_empty() {
        return entity_errors;
    }
    errors.extend(entity_errors);
    errors
}

#[cfg(test)]
#[path = "validation_tests.rs"]
mod tests;
