//! Mode 1 watched-validator declarations, scene validator, and O(dirty) live guards for 3D physics.
use crate::{
    CHARACTER_BALANCE, CHARACTER_CONTROLLER, CHARACTER_FRAME, CHARACTER_MOTION, CHARACTER_MOTOR,
    CHARACTER_PLATFORM, CHARACTER_RIDE, COLLIDER, COLLISION_GROUPS, COMPOUND_COLLIDER,
    CONVEX_COLLIDER, CharacterController, CharacterFrame, Collider, CompoundCollider,
    ConvexCollider, GROUND_PROBE, MAX_BODIES, NAV_AGENT, NAVIGATION_CARRIERS, NAVIGATION_OBSTACLE,
    PHYSICS_JOINT, RIGID_BODY, RigidBody, TRIMESH_COLLIDER, TriMeshCollider, VEHICLE, character,
    geometry, validate_parent_matrix,
};
use engine_core::{EngineBuilder, Terrain, Transform};
use serde::Deserialize;
use std::collections::BTreeSet;

fn validate_physics_scene(
    context: &engine_model::ValidationContext<'_>,
) -> Vec<engine_model::Diagnostic> {
    let scene = context.scene();
    let mut diagnostics = Vec::new();
    let count = scene
        .entities
        .values()
        .filter(|e| e.components.contains_key(RIGID_BODY))
        .count();
    if count > MAX_BODIES {
        diagnostics.push(engine_model::Diagnostic {
            code: "physics_capacity".into(),
            path: "/entities".into(),
            message: format!("At most {MAX_BODIES} rigid bodies are supported"),
        });
    }
    for (id, e) in &scene.entities {
        if !e.components.contains_key(RIGID_BODY) {
            continue;
        }
        if let Some(mut parent_id) = e.parent.as_deref() {
            let mut visited = BTreeSet::new();
            let mut transforms = Vec::new();
            loop {
                if !visited.insert(parent_id) {
                    break;
                }
                let Some(ancestor) = scene.entities.get(parent_id) else {
                    break;
                };
                if ancestor.components.contains_key(RIGID_BODY) {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "physics_parent",
                        format!("/entities/{id}/parent"),
                        "A physical body cannot descend from another physical body; use a nonphysical prefab anchor",
                    ));
                    break;
                }
                if let Some(live) =
                    context.runtime_component::<Transform>(parent_id, engine_model::TRANSFORM)
                {
                    transforms.push(live.clone());
                } else if let Some(value) = ancestor.components.get(engine_model::TRANSFORM)
                    && let Ok(transform) = Transform::deserialize(value)
                {
                    transforms.push(transform);
                }
                match ancestor.parent.as_deref() {
                    Some(next) => parent_id = next,
                    None => break,
                }
            }
            let mut matrix = glam::Mat4::IDENTITY;
            for transform in transforms.iter().rev() {
                matrix *= glam::Mat4::from_scale_rotation_translation(
                    glam::Vec3::from_array(transform.scale),
                    glam::Quat::from_array(transform.rotation),
                    glam::Vec3::from_array(transform.translation),
                );
            }
            if let Err(message) = validate_parent_matrix(matrix) {
                diagnostics.push(engine_model::Diagnostic::new(
                    "physics_parent_transform",
                    format!("/entities/{id}/parent"),
                    message,
                ));
            }
        }
        if e.components.contains_key("engine.body@1") {
            diagnostics.push(engine_model::Diagnostic {
                code: "physics_authority_conflict".into(),
                path: format!("/entities/{id}/components"),
                message: "An entity cannot use both arena engine.body@1 and Rapier engine.rigid_body@1 simulation authorities".into(),
            });
        }
    }
    diagnostics
}

pub(crate) fn register_scene_validator_declarations(
    builder: &mut EngineBuilder,
) -> Result<(), String> {
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.physics.scene@1", validate_physics_scene)?;
    // Declare exact per-validator payload reads and presence triggers for every
    // built-in 3D physics scene validator (preserving the 3 core physics-helper
    // validators' existing fine-grained declarations).
    let registry = builder.model_registry_mut();
    // `engine.physics.characters@1` borrows withheld live `CharacterController`,
    // `RigidBody`, `Collider`, and `Transform` via `ValidationContext::runtime_component`.
    registry.declare_builtin_scene_validator_reads(
        "engine.physics.characters@1",
        &[],
        &[(&[CHARACTER_CONTROLLER], &[CHARACTER_FRAME])],
        Some(&[CHARACTER_CONTROLLER]),
    )?;
    registry.declare_builtin_scene_validator_borrow::<CharacterController>(
        "engine.physics.characters@1",
        CHARACTER_CONTROLLER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<RigidBody>(
        "engine.physics.characters@1",
        RIGID_BODY,
    )?;
    registry.declare_builtin_scene_validator_borrow::<Collider>(
        "engine.physics.characters@1",
        COLLIDER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<Transform>(
        "engine.physics.characters@1",
        engine_model::TRANSFORM,
    )?;
    registry.declare_builtin_scene_validator_reads(
        CHARACTER_FRAME,
        &[],
        &[(&[CHARACTER_FRAME], &[CHARACTER_FRAME])],
        Some(&[CHARACTER_FRAME]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        CHARACTER_RIDE,
        &[],
        &[(&[CHARACTER_RIDE], &[CHARACTER_RIDE])],
        Some(&[CHARACTER_RIDE]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.physics.character_motion@1",
        &[],
        &[(&[CHARACTER_MOTION], &[CHARACTER_MOTION, CHARACTER_MOTOR])],
        Some(&[CHARACTER_MOTION]),
    )?;
    registry.declare_builtin_scene_validator_borrow::<CharacterController>(
        "engine.physics.character_motion@1",
        CHARACTER_CONTROLLER,
    )?;
    // `engine.physics.geometry@1` borrows withheld live `RigidBody`, `Collider`,
    // and `Transform` via `ValidationContext::runtime_component`.
    registry.declare_builtin_scene_validator_reads(
        "engine.physics.geometry@1",
        &[],
        &[
            (&[TRIMESH_COLLIDER], &[TRIMESH_COLLIDER]),
            (&[CONVEX_COLLIDER], &[CONVEX_COLLIDER]),
            (&[COMPOUND_COLLIDER], &[COMPOUND_COLLIDER]),
            (&[engine_model::TERRAIN], &[engine_model::TERRAIN]),
        ],
        Some(&[RIGID_BODY]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.character_environment@1",
        &[],
        &[
            (
                &[GROUND_PROBE],
                &[
                    GROUND_PROBE,
                    engine_features::TWO_BONE_IK,
                    engine_features::JOINT_CONSTRAINT,
                ],
            ),
            (&[CHARACTER_BALANCE], &[CHARACTER_BALANCE, GROUND_PROBE]),
        ],
        Some(&[GROUND_PROBE, CHARACTER_BALANCE]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.physics.joints@1",
        &[],
        &[(&[PHYSICS_JOINT], &[PHYSICS_JOINT, RIGID_BODY])],
        Some(&[PHYSICS_JOINT]),
    )?;
    // `engine.physics.scene@1` borrows withheld live ancestor `Transform`
    // via `ValidationContext::runtime_component`.
    registry.declare_builtin_scene_validator_reads(
        "engine.physics.scene@1",
        &[],
        &[],
        Some(&[RIGID_BODY]),
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.physics.navigation@1",
        &[],
        &[(&[NAV_AGENT], &[NAV_AGENT])],
        Some(&[NAV_AGENT, NAVIGATION_OBSTACLE]),
    )?;
    // The unbound ride-link check can borrow a live mesh. Explicit
    // carriers also need the raw mesh, body kind and station transforms.
    registry.declare_builtin_scene_validator_reads(
        "engine.navigation_carriers@1",
        &[],
        &[(
            &[NAVIGATION_CARRIERS],
            &[
                NAVIGATION_CARRIERS,
                engine_features::NAVIGATION_MESH,
                engine_model::TRANSFORM,
                RIGID_BODY,
            ],
        )],
        Some(&[NAVIGATION_CARRIERS, engine_features::NAVIGATION_MESH]),
    )?;
    registry.declare_builtin_scene_validator_borrow::<engine_features::NavigationMesh>(
        "engine.navigation_carriers@1",
        engine_features::NAVIGATION_MESH,
    )?;
    // `engine.character_platforms@2` borrows withheld live `RigidBody`,
    // `Collider`, and `Transform` via `ValidationContext::runtime_component`.
    registry.declare_builtin_scene_validator_reads(
        "engine.character_platforms@2",
        &[],
        &[(&[CHARACTER_PLATFORM], &[CHARACTER_PLATFORM])],
        Some(&[CHARACTER_PLATFORM]),
    )?;
    registry.declare_builtin_scene_validator_borrow::<RigidBody>(
        "engine.character_platforms@2",
        RIGID_BODY,
    )?;
    registry.declare_builtin_scene_validator_borrow::<Collider>(
        "engine.character_platforms@2",
        COLLIDER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<Transform>(
        "engine.character_platforms@2",
        engine_model::TRANSFORM,
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.vehicle.scene@1",
        &[],
        &[(
            &[VEHICLE],
            &[
                VEHICLE,
                RIGID_BODY,
                COLLIDER,
                engine_model::TRANSFORM,
                COLLISION_GROUPS,
                TRIMESH_COLLIDER,
                CONVEX_COLLIDER,
                COMPOUND_COLLIDER,
            ],
        )],
        Some(&[VEHICLE]),
    )?;
    // Declare exact steady-state dirty-scoped watch dependencies for every built-in
    // 3D physics scene validator so unchanged ticks stay in O(dirty) Mode 1.
    registry.declare_builtin_scene_validator_watch(
        "engine.physics.scene@1",
        &[],
        &[],
        true,
        true,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.physics.geometry@1",
        &[RIGID_BODY, COLLIDER, engine_model::TRANSFORM],
        &[
            (&[TRIMESH_COLLIDER], &[TRIMESH_COLLIDER]),
            (&[CONVEX_COLLIDER], &[CONVEX_COLLIDER]),
            (&[COMPOUND_COLLIDER], &[COMPOUND_COLLIDER]),
            (&[engine_model::TERRAIN], &[engine_model::TERRAIN]),
        ],
        true,
        true,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.physics.characters@1",
        &[
            CHARACTER_CONTROLLER,
            RIGID_BODY,
            COLLIDER,
            engine_model::TRANSFORM,
        ],
        &[(&[CHARACTER_FRAME], &[CHARACTER_FRAME])],
        true,
        true,
    )?;
    registry.declare_builtin_scene_validator_watch(
        CHARACTER_FRAME,
        &[CHARACTER_FRAME],
        &[],
        false,
        false,
    )?;
    registry.declare_builtin_scene_validator_watch(
        CHARACTER_RIDE,
        &[CHARACTER_RIDE],
        &[],
        false,
        false,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.physics.character_motion@1",
        &[CHARACTER_MOTION, CHARACTER_CONTROLLER, CHARACTER_MOTOR],
        &[],
        false,
        false,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.character_environment@1",
        &[],
        &[
            (
                &[GROUND_PROBE],
                &[
                    GROUND_PROBE,
                    engine_features::TWO_BONE_IK,
                    engine_features::JOINT_CONSTRAINT,
                ],
            ),
            (&[CHARACTER_BALANCE], &[CHARACTER_BALANCE, GROUND_PROBE]),
        ],
        false,
        false,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.physics.joints@1",
        &[PHYSICS_JOINT, RIGID_BODY],
        &[],
        false,
        false,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.physics.navigation@1",
        &[],
        &[(&[NAV_AGENT], &[NAV_AGENT])],
        false,
        false,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.navigation_carriers@1",
        &[engine_features::NAVIGATION_MESH],
        &[(
            &[NAVIGATION_CARRIERS],
            &[NAVIGATION_CARRIERS, engine_model::TRANSFORM, RIGID_BODY],
        )],
        true,
        true,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.character_platforms@2",
        &[
            CHARACTER_PLATFORM,
            RIGID_BODY,
            COLLIDER,
            engine_model::TRANSFORM,
        ],
        &[],
        true,
        true,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.vehicle.scene@1",
        &[VEHICLE, RIGID_BODY, COLLIDER],
        &[],
        false,
        false,
    )?;
    // Register O(dirty) live guards for hot-path 3D physics validators so pure motion
    // and velocity updates validate dirty entities directly in Mode 1 while catching
    // every invalid scale/rotation/shape/kind mutation on the exact tick it occurs.
    builder.register_scene_validator_live_guard(
        "engine.physics.geometry@1",
        &[RIGID_BODY, COLLIDER, engine_model::TRANSFORM],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            if view.parent().is_some() || world.has_children_by_handle(handle) {
                return false;
            }
            let (Some(body), Some(collider)) = (view.get::<RigidBody>(), view.get::<Collider>())
            else {
                return true;
            };
            if view.get::<TriMeshCollider>().is_some()
                || view.get::<ConvexCollider>().is_some()
                || view.get::<CompoundCollider>().is_some()
                || view.get::<Terrain>().is_some()
            {
                let Some(transform) = view.get::<Transform>() else {
                    return false;
                };
                let Some(physics) = world.resource::<crate::PhysicsState>() else {
                    return false;
                };
                let Some(link) = physics.links.get_by_handle_checked(handle, view.id()) else {
                    return false;
                };
                return link.validated_shape.0.is_some()
                    && link.parent_matrix.is_none()
                    && link.last_transform.scale == transform.scale
                    && link.config.kind == body.kind
                    && link.collider_config == *collider
                    && link.mesh_config.is_some() == view.get::<TriMeshCollider>().is_some()
                    && link.convex_config.is_some() == view.get::<ConvexCollider>().is_some()
                    && link.compound_config.is_some() == view.get::<CompoundCollider>().is_some()
                    && link.terrain_config.is_some() == view.get::<Terrain>().is_some();
            }
            let Some(transform) = view.get::<Transform>() else {
                return true;
            };
            geometry::validate_shape(body, collider, transform, None, None, None, None).is_ok()
        },
    )?;
    builder.register_scene_validator_live_guard(
        "engine.physics.characters@1",
        &[
            CHARACTER_CONTROLLER,
            RIGID_BODY,
            COLLIDER,
            engine_model::TRANSFORM,
            CHARACTER_FRAME,
        ],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            if view.parent().is_some() || world.has_children_by_handle(handle) {
                return false;
            }
            let (Some(config), Some(body), Some(collider)) = (
                view.get::<CharacterController>(),
                view.get::<RigidBody>(),
                view.get::<Collider>(),
            ) else {
                return true;
            };
            let Some(transform) = view.get::<Transform>() else {
                return true;
            };
            character::validate_character(
                config,
                body,
                collider,
                transform,
                view.get::<CharacterFrame>(),
            )
            .is_ok()
        },
    )?;
    Ok(())
}
