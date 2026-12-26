//! Transform/parent helpers, scene-to-Rapier reconciliation, and activation synchronization.
use crate::simulation::{MAX_SCRATCH_CAP_3D, SIMULATION_SCRATCH_3D, cap_vec_3d};
use crate::state::{ComplexGeomStamp, ReconcilePlan, ShapeSourceFlags};
use crate::{
    BodyLink, BodyMassProperties3d, BodyMotionSettings3d, CharacterController, CharacterPlatform,
    CharacterPush, Collider, CollisionGroups, CompoundCollider, ConvexCollider, MAX_BODIES,
    PhysicsJoint, PhysicsMaterial3d, PhysicsState, RigidBody, ShapeProof, TriMeshCollider, Vehicle,
    character, character_motion, character_push, collision_exceptions, geometry, joints,
    joints_backend, mass_properties, material, motion_settings, platform, same_rigid_body_bits,
    same_transform_bits, sync_physics_handles, vehicle,
};
use engine_core::{EngineWorld, EntityHandle, Terrain, TickContext, Transform};
use rapier3d::prelude::*;

pub(crate) fn pose(transform: &Transform) -> Pose {
    Pose::from_parts(
        Vector::from_array(transform.translation),
        Rotation::from_xyzw(
            transform.rotation[0],
            transform.rotation[1],
            transform.rotation[2],
            transform.rotation[3],
        ),
    )
}

pub(crate) fn physical_parent(
    world: &EngineWorld,
    id: &str,
) -> Result<Option<[[f32; 4]; 4]>, String> {
    physical_parent_from(world, world.parent(id))
}

pub(crate) fn physical_parent_for_view(
    world: &EngineWorld,
    view: &engine_core::EntityView<'_>,
) -> Result<Option<[[f32; 4]; 4]>, String> {
    let Some(parent) = view.parent() else {
        return Ok(None);
    };
    let mut ancestor = world.parent_handle(view.handle());
    while let Some(handle) = ancestor {
        if world.get_by_handle::<RigidBody>(handle).is_some() {
            return Err("Nested physical bodies are unsupported; use a nonphysical anchor".into());
        }
        ancestor = world.parent_handle(handle);
    }
    let matrix = world.world_matrix(parent)?;
    validate_parent_matrix(matrix)?;
    Ok(Some(matrix.to_cols_array_2d()))
}

pub(crate) fn physical_parent_from(
    world: &EngineWorld,
    parent: Option<&str>,
) -> Result<Option<[[f32; 4]; 4]>, String> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    let mut ancestor = Some(parent);
    while let Some(id) = ancestor {
        if world.get::<RigidBody>(id).is_some() {
            return Err("Nested physical bodies are unsupported; use a nonphysical anchor".into());
        }
        ancestor = world.parent(id);
    }
    let matrix = world.world_matrix(parent)?;
    validate_parent_matrix(matrix)?;
    Ok(Some(matrix.to_cols_array_2d()))
}

pub(crate) fn validate_parent_matrix(matrix: glam::Mat4) -> Result<(), String> {
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let rebuilt = glam::Mat4::from_scale_rotation_translation(scale, rotation, translation);
    let error = matrix
        .to_cols_array()
        .iter()
        .zip(rebuilt.to_cols_array())
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    if !scale.is_finite()
        || scale.min_element() <= 0.
        || (scale.max_element() - scale.min_element()).abs() > 1e-5 * scale.max_element()
        || error > 1e-4 * scale.max_element().max(1.)
    {
        return Err(
            "Physical body parents must have positive uniform world scale without shear".into(),
        );
    }
    Ok(())
}

pub(crate) fn physical_world_transform(
    local: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Result<Transform, String> {
    let Some(parent) = parent else {
        return Ok(local.clone());
    };
    let matrix = glam::Mat4::from_cols_array_2d(&parent);
    let (scale, rotation, _) = matrix.to_scale_rotation_translation();
    let position = matrix.transform_point3(glam::Vec3::from_array(local.translation));
    let rotation = (rotation * glam::Quat::from_array(local.rotation)).normalize();
    Ok(Transform {
        translation: position.to_array(),
        rotation: rotation.to_array(),
        scale: local.scale.map(|v| v * scale.x),
    })
}

pub(crate) fn physical_local_transform(
    world: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Transform {
    let Some(parent) = parent else {
        return world.clone();
    };
    let matrix = glam::Mat4::from_cols_array_2d(&parent);
    let (scale, rotation, _) = matrix.to_scale_rotation_translation();
    Transform {
        translation: matrix
            .inverse()
            .transform_point3(glam::Vec3::from_array(world.translation))
            .to_array(),
        rotation: (rotation.inverse() * glam::Quat::from_array(world.rotation))
            .normalize()
            .to_array(),
        scale: world.scale.map(|v| v / scale.x),
    }
}

pub(crate) fn pose_near(a: &Transform, b: &Transform) -> bool {
    a.translation
        .iter()
        .zip(b.translation)
        .all(|(a, b)| (a - b).abs() <= 1e-4 * (1. + a.abs().max(b.abs())))
        && a.scale
            .iter()
            .zip(b.scale)
            .all(|(a, b)| (a - b).abs() <= 1e-4 * (1. + a.abs().max(b.abs())))
        && (glam::Quat::from_array(a.rotation)
            .dot(glam::Quat::from_array(b.rotation))
            .abs()
            - 1.)
            .abs()
            < 1e-4
}

/// Observe the exact pose that reconciliation will sweep. Recomposition of an
/// unchanged parented local pose introduces another float roundtrip; the cached
/// solver pose remains authoritative until the local transform or parent changes.
pub(crate) fn observed_physical_transform(
    world: &EngineWorld,
    id: &str,
    local: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Result<Transform, String> {
    if let Some(previous) = world
        .resource::<PhysicsState>()
        .and_then(|state| state.links.get(id))
        .filter(|link| {
            &link.last_local == local && link.parent_matrix.as_deref() == parent.as_ref()
        })
    {
        Ok(previous.last_transform.clone())
    } else {
        physical_world_transform(local, parent)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ReconcileIntent {
    /// Authored edits publish complete poses without advancing the solver.
    ImmediatePose,
    /// Ordinary kinematic movement keeps its next-step velocity/contact semantics.
    PrepareStep,
}

pub(crate) struct RebuildBody3d {
    id: String,
    handle: EntityHandle,
    generation: u64,
    transform: Transform,
    local: Transform,
    parent: Option<[[f32; 4]; 4]>,
    config: RigidBody,
    collider: Collider,
    mesh: Option<TriMeshCollider>,
    terrain: Option<Box<engine_model::TerrainDefinition>>,
    convex: Option<ConvexCollider>,
    compound: Option<CompoundCollider>,
    groups: Option<CollisionGroups>,
    character: bool,
    platform: bool,
    platform_policy: Option<CharacterPlatform>,
}

pub(crate) struct UpdateBody3d {
    handle: EntityHandle,
    link_idx: usize,
    transform: Option<Transform>,
    local: Option<Transform>,
    parent: Option<Option<[[f32; 4]; 4]>>,
    config: Option<RigidBody>,
    character: bool,
    platform: bool,
    platform_policy: Option<Option<CharacterPlatform>>,
}

#[cfg(test)]
thread_local! {
    static FORCE_FULL_RECONCILE_3D: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FULL_RECONCILE_CALLS_3D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FAST_SKIP_RECONCILE_CALLS_3D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INCREMENTAL_RECONCILE_CALLS_3D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INCREMENTAL_RECONCILE_BODIES_3D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn set_force_full_reconcile(force: bool) {
    FORCE_FULL_RECONCILE_3D.with(|c| c.set(force));
}

#[cfg(test)]
pub(crate) fn reset_reconcile_counters() {
    FULL_RECONCILE_CALLS_3D.with(|c| c.set(0));
    FAST_SKIP_RECONCILE_CALLS_3D.with(|c| c.set(0));
    INCREMENTAL_RECONCILE_CALLS_3D.with(|c| c.set(0));
    INCREMENTAL_RECONCILE_BODIES_3D.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn reconcile_counters() -> (usize, usize) {
    (
        FULL_RECONCILE_CALLS_3D.with(std::cell::Cell::get),
        FAST_SKIP_RECONCILE_CALLS_3D.with(std::cell::Cell::get),
    )
}

#[cfg(test)]
pub(crate) fn incremental_reconcile_counters() -> (usize, usize) {
    (
        INCREMENTAL_RECONCILE_CALLS_3D.with(std::cell::Cell::get),
        INCREMENTAL_RECONCILE_BODIES_3D.with(std::cell::Cell::get),
    )
}

pub(crate) fn stamp_reconciled(world: &EngineWorld) {
    if let Some(physics) = world.resource::<PhysicsState>() {
        physics.stamp_reconciled(world);
    }
}

/// Apply collected removals, rebuilds, and in-place updates onto `PhysicsState`.
/// Returns `(structural_change, legacy_material_dirty)`.
fn apply_reconcile_changes(
    world: &mut EngineWorld,
    intent: ReconcileIntent,
    removed: &mut Vec<String>,
    rebuilds: &mut Vec<RebuildBody3d>,
    updates: &mut Vec<UpdateBody3d>,
) -> Result<(bool, bool), String> {
    if removed.is_empty() && rebuilds.is_empty() && updates.is_empty() {
        return Ok((false, false));
    }
    let mut legacy_material_dirty = false;
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Physics plugin resource missing")?;
    let structural_change = !removed.is_empty() || !rebuilds.is_empty();
    let static_pose_changed = !structural_change
        && updates.iter().any(|u| {
            u.transform.is_some()
                && physics.links.entries()[u.link_idx].value.config.kind == "fixed"
        });
    if structural_change || static_pose_changed {
        physics.invalidate_query_cache();
        physics.invalidate_character_cache();
    }
    let saved_pairs =
        if structural_change && (!physics.contacts.is_empty() || !physics.sensors.is_empty()) {
            Some(physics.snapshot_contact_ids())
        } else {
            None
        };
    let mut reincarnated = Vec::new();
    if structural_change {
        physics.invalidate_body_index();
        physics.material_links_valid = false;
    }
    for id in removed.drain(..) {
        if let Some(link) = physics.links.remove(&id) {
            physics.sub_geom_counts(PhysicsState::link_geom_counts(&link));
            physics.world.remove_body(link.body);
        }
    }
    for RebuildBody3d {
        id,
        handle,
        generation,
        transform,
        local,
        parent,
        config,
        collider,
        mesh,
        terrain,
        convex,
        compound,
        groups,
        character,
        platform,
        platform_policy,
    } in rebuilds.drain(..)
    {
        if parent.is_some() {
            physics.has_parented_links = true;
        }
        // A new incarnation must not inherit the previous entity's contact identity.
        // Zero-time reconciliation emits no events; the next completed step observes
        // fresh starts/enters for the replacement body.
        if physics
            .links
            .get(&id)
            .is_some_and(|l| l.generation != generation)
        {
            reincarnated.push(id.clone());
        }
        let angular_velocity = if let Some(old) = physics.links.remove(&id) {
            physics.sub_geom_counts(PhysicsState::link_geom_counts(&old));
            // Mass/shape edits replace the Rapier allocation, not
            // the body's motion. Preserve angular velocity for dynamic to
            // dynamic replacement, just as the component carries linvel.
            // A change of authority starts with zero angular velocity.
            let velocity = if old.generation == generation
                && old.config.kind == "dynamic"
                && config.kind == "dynamic"
            {
                physics.world.bodies[old.body].angvel()
            } else {
                Vector::ZERO
            };
            physics.world.remove_body(old.body);
            velocity
        } else {
            Vector::ZERO
        };
        let angular_velocity = platform_policy
            .as_ref()
            .map_or(angular_velocity, |p| Vector::new(0., p.yaw_speed, 0.));
        let body = match config.kind.as_str() {
            "fixed" => RigidBodyBuilder::fixed(),
            "kinematic" if platform => RigidBodyBuilder::kinematic_velocity_based(),
            "kinematic" => RigidBodyBuilder::kinematic_position_based(),
            _ => RigidBodyBuilder::dynamic(),
        }
        .pose(pose(&transform))
        .linvel(Vector::from_array(config.velocity))
        .angvel(angular_velocity)
        .gravity_scale(config.gravity_scale)
        .ccd_enabled(true);
        let mut shape = geometry::build_shape(
            &collider,
            &transform,
            mesh.as_ref(),
            convex.as_ref(),
            compound.as_ref(),
            terrain.as_deref(),
        )?;
        let built_shape = shape.shape.clone();
        if config.kind == "kinematic" {
            // Every kinematic body, not only character motors, must produce
            // fixed/kinematic sensor events. Rapier still owns physical response.
            shape = shape.active_collision_types(
                ActiveCollisionTypes::default()
                    | ActiveCollisionTypes::KINEMATIC_FIXED
                    | ActiveCollisionTypes::KINEMATIC_KINEMATIC,
            );
        }
        let (body, collider_handle) = physics.world.insert(
            body,
            shape
                .mass(config.mass)
                .restitution(config.restitution)
                .friction(config.friction)
                .sensor(collider.sensor)
                .active_events(ActiveEvents::COLLISION_EVENTS)
                .collision_groups(groups.as_ref().map_or_else(
                    || CollisionGroups::default().backend(),
                    CollisionGroups::backend,
                )),
        );
        let expected_mass_properties = physics.world.colliders[collider_handle].mass_properties();
        let validated_shape = ShapeProof::new(
            built_shape,
            expected_mass_properties,
            &config,
            &collider,
            &transform,
            ShapeSourceFlags {
                has_mesh: mesh.is_some(),
                has_terrain: terrain.is_some(),
                has_convex: convex.is_some(),
                has_compound: compound.is_some(),
            },
            None,
        );
        let new_geom_counts =
            PhysicsState::geom_counts(mesh.as_ref(), convex.as_ref(), compound.as_ref());
        let local_matches_world = parent.is_none() && same_transform_bits(&local, &transform);
        physics.links.insert_with_handle(
            id,
            Some(handle),
            BodyLink {
                enabled: true,
                generation,
                body,
                collider: collider_handle,
                config,
                motion_settings: None,
                mass_properties: None,
                physics_material: None,
                collider_config: collider,
                mesh_config: mesh.map(Box::new),
                terrain_config: terrain,
                convex_config: convex.map(Box::new),
                compound_config: compound.map(Box::new),
                groups_config: groups.map(Box::new),
                character,
                platform,
                platform_policy: platform_policy.map(Box::new),
                last_transform: transform,
                last_local: local,
                parent_matrix: parent.map(Box::new),
                motion_receipt: None,
                motion_suspended: false,
                validated_shape,
                geom_stamp: ComplexGeomStamp::default(),
                last_body_pose_bits: None,
                local_matches_world,
            },
        );
        physics.add_geom_counts(new_geom_counts);
    }
    if let Some((saved_contacts, saved_sensors)) = saved_pairs {
        physics.restore_contact_ids(saved_contacts, saved_sensors, &|id| {
            reincarnated.iter().any(|r| r == id)
        });
    }
    for UpdateBody3d {
        handle,
        link_idx,
        transform,
        local,
        parent,
        config,
        character,
        platform,
        platform_policy,
    } in updates.drain(..)
    {
        if parent.as_ref().is_some_and(Option::is_some) {
            physics.has_parented_links = true;
        }
        let link = if !structural_change {
            &mut physics.links.get_index_mut(link_idx).value
        } else {
            physics
                .links
                .get_by_handle_scan_mut(handle)
                .expect("reconciled physics link by handle")
        };
        if let Some(ref cfg) = config
            && (cfg.friction != link.config.friction || cfg.restitution != link.config.restitution)
        {
            legacy_material_dirty = true;
        }
        let pose_differs = transform
            .as_ref()
            .is_some_and(|t| t != &link.last_transform);
        let vel_differs = config
            .as_ref()
            .is_some_and(|c| c.velocity != link.config.velocity);
        let policy_differs = platform_policy
            .as_ref()
            .is_some_and(|p| p.as_ref() != link.platform_policy.as_deref());
        // Rapier's mutable indexing queues a body as modified even when no
        // setter runs. Preserve complete solver state during a no-op edit.
        if pose_differs || vel_differs || policy_differs {
            let body = &mut physics.world.bodies[link.body];
            if pose_differs {
                let next_t = transform.as_ref().unwrap();
                let kind = config
                    .as_ref()
                    .map_or(link.config.kind.as_str(), |c| c.kind.as_str());
                if matches!(intent, ReconcileIntent::PrepareStep)
                    && kind == "kinematic"
                    && !character
                    && !platform
                {
                    body.set_next_kinematic_position(pose(next_t));
                } else {
                    // Rapier updates both current and next poses here. A
                    // zero-time edit must not leave a queued destination
                    // behind a cache that already describes the new pose.
                    body.set_position(pose(next_t), true);
                }
            }
            if policy_differs {
                let next_policy = platform_policy.as_ref().unwrap();
                body.set_angvel(
                    Vector::new(0., next_policy.as_ref().map_or(0., |p| p.yaw_speed), 0.),
                    true,
                );
            }
            if vel_differs {
                body.set_linvel(Vector::from_array(config.as_ref().unwrap().velocity), true);
            }
        }
        if let Some(cfg) = config {
            link.config = cfg;
        }
        if let Some(policy) = platform_policy {
            link.platform_policy = policy.map(Box::new);
        }
        if let Some(t) = transform {
            link.last_transform = t;
            link.last_body_pose_bits = None;
        }
        if let Some(l) = local {
            link.last_local = l;
            link.last_body_pose_bits = None;
        }
        if let Some(p) = parent {
            link.parent_matrix = p.map(Box::new);
            link.last_body_pose_bits = None;
        }
        link.local_matches_world = link.parent_matrix.is_none()
            && same_transform_bits(&link.last_local, &link.last_transform);
        let updated_body = link.body;
        if link.validated_shape.0.is_none() {
            let collider = &physics.world.colliders[link.collider];
            let collider_shape = collider.shared_shape();
            if geometry::shape_matches(link, collider_shape)
                && let Ok(expected_mass) = mass_properties::resolve(
                    collider_shape,
                    link.config.mass,
                    link.mass_properties.as_deref(),
                )
                && collider.mass_properties() == expected_mass
            {
                link.validated_shape = ShapeProof::new(
                    collider_shape.clone(),
                    expected_mass,
                    &link.config,
                    &link.collider_config,
                    &link.last_transform,
                    ShapeSourceFlags {
                        has_mesh: link.mesh_config.is_some(),
                        has_terrain: link.terrain_config.is_some(),
                        has_convex: link.convex_config.is_some(),
                        has_compound: link.compound_config.is_some(),
                    },
                    link.mass_properties.clone(),
                );
            }
        }
        physics.mark_body_dirty(updated_body);
    }
    Ok((structural_change, legacy_material_dirty))
}

/// O(k) incremental 3D reconciliation over the `k <= 512` dirty handles logged since
/// `since_epoch`. Returns `Ok(true)` when reconciliation completed incrementally, or
/// `Ok(false)` to fall back seamlessly to full O(N) reconciliation.
fn try_reconcile_incremental(
    world: &mut EngineWorld,
    intent: ReconcileIntent,
    since_epoch: u64,
) -> Result<bool, String> {
    let has_trimesh = world.has_component_type::<TriMeshCollider>();
    let has_terrain = world.has_component_type::<Terrain>();
    let has_convex = world.has_component_type::<ConvexCollider>();
    let has_compound = world.has_component_type::<CompoundCollider>();
    let has_groups = world.has_component_type::<CollisionGroups>();
    let has_character = world.has_component_type::<CharacterController>();
    let has_platform = world.has_component_type::<CharacterPlatform>();
    let has_motion_settings = world.has_component_type::<BodyMotionSettings3d>();
    let has_mass_properties = world.has_component_type::<BodyMassProperties3d>();
    let has_physics_material = world.has_component_type::<PhysicsMaterial3d>();
    let has_joints = world.has_component_type::<PhysicsJoint>();
    let has_vehicle = world.has_component_type::<Vehicle>();
    let has_character_push = world.has_component_type::<CharacterPush>();
    let has_activation = world.has_activation_overrides();

    let (mut dirty_links, mut removed, mut rebuilds, mut updates) =
        SIMULATION_SCRATCH_3D.with(|cell| {
            cell.try_borrow_mut()
                .map(|mut s| {
                    (
                        std::mem::take(&mut s.reconcile_dirty_links),
                        std::mem::take(&mut s.reconcile_removed),
                        std::mem::take(&mut s.reconcile_rebuilds),
                        std::mem::take(&mut s.reconcile_updates),
                    )
                })
                .unwrap_or_default()
        });
    dirty_links.clear();
    removed.clear();
    rebuilds.clear();
    updates.clear();

    let mut need_motion_settings = false;
    let mut need_mass_properties = false;
    let mut need_material = false;
    let mut need_joints = false;
    let mut need_vehicle = false;
    let mut need_character = false;
    let mut need_character_push = false;
    let mut need_platform = false;
    let mut need_activation = false;

    let collect_result: Result<bool, String> = (|| {
        let Some(dirty_entries) = world.physics3d_dirty_handles_since(since_epoch) else {
            return Ok(false);
        };
        let Some(physics) = world.resource::<PhysicsState>() else {
            return Ok(false);
        };
        for &(_, handle) in dirty_entries {
            if let Some(link_idx) = physics.links.index_by_handle_trusted(handle) {
                if physics.links.entries()[link_idx].handle != Some(handle) {
                    return Ok(false);
                }
                dirty_links.push((link_idx, handle));
            } else {
                // Non-body entity had a PHYSICS3D-flagged component mutated (for example a
                // camera's Transform, a nonphysical parent anchor, or a standalone joint).
                if physics.has_parented_links {
                    return Ok(false);
                }
                let Some(view) = world.entity_view_by_handle(handle) else {
                    return Ok(false);
                };
                if view.get::<RigidBody>().is_some()
                    || view.get::<Collider>().is_some()
                    || (has_joints && view.get::<PhysicsJoint>().is_some())
                    || (has_vehicle && view.get::<Vehicle>().is_some())
                    || (has_character_push && view.get::<CharacterPush>().is_some())
                    || (has_character && view.get::<CharacterController>().is_some())
                    || (has_platform && view.get::<CharacterPlatform>().is_some())
                    || (has_trimesh && view.get::<TriMeshCollider>().is_some())
                    || (has_convex && view.get::<ConvexCollider>().is_some())
                    || (has_compound && view.get::<CompoundCollider>().is_some())
                    || (has_groups && view.get::<CollisionGroups>().is_some())
                    || (has_motion_settings && view.get::<BodyMotionSettings3d>().is_some())
                    || (has_mass_properties && view.get::<BodyMassProperties3d>().is_some())
                    || (has_physics_material && view.get::<PhysicsMaterial3d>().is_some())
                {
                    return Ok(false);
                }
            }
        }
        // Sort by ascending `link_idx` (identical to ascending UUID order) for bit-exact
        // Rapier handle/update order vs full reconcile.
        dirty_links.sort_unstable_by_key(|&(idx, _)| idx);
        dirty_links.dedup_by_key(|(idx, _)| *idx);

        let has_any_optional = has_trimesh
            || has_terrain
            || has_convex
            || has_compound
            || has_groups
            || has_character
            || has_platform;
        let swap_epoch = world.world_mutation_stamp().swap_epoch();
        let ecs_tick = world.ecs_change_tick();
        let (mut add_v, mut add_t, mut add_p) = (0usize, 0usize, 0usize);
        let (mut sub_v, mut sub_t, mut sub_p) = (0usize, 0usize, 0usize);

        for &(link_idx, handle) in &dirty_links {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return Ok(false);
            };
            let Some(config) = view.get::<RigidBody>() else {
                return Ok(false);
            };
            let local = view
                .get::<Transform>()
                .ok_or("Rigid body missing transform")?;
            let collider = view
                .get::<Collider>()
                .ok_or("Rigid body missing collider")?;
            let entry = &physics.links.entries()[link_idx];
            if entry.id != view.id() {
                return Ok(false);
            }
            let link = &entry.value;

            if has_motion_settings && view.get::<BodyMotionSettings3d>().is_some() {
                need_motion_settings = true;
            }
            if has_mass_properties && view.get::<BodyMassProperties3d>().is_some() {
                need_mass_properties = true;
            }
            if has_physics_material && view.get::<PhysicsMaterial3d>().is_some() {
                need_material = true;
            }
            if has_joints && view.get::<PhysicsJoint>().is_some() {
                need_joints = true;
            }
            if has_vehicle && view.get::<Vehicle>().is_some() {
                need_vehicle = true;
            }
            if has_character && view.get::<CharacterController>().is_some() {
                need_character = true;
            }
            if has_character_push && view.get::<CharacterPush>().is_some() {
                need_character_push = true;
            }
            if has_platform && view.get::<CharacterPlatform>().is_some() {
                need_platform = true;
            }
            if has_activation && view.get::<engine_core::activation::Activation>().is_some() {
                need_activation = true;
            }

            if link.local_matches_world
                && link.parent_matrix.is_none()
                && link.validated_shape.0.is_some()
                && link.groups_config.is_none()
                && !link.character
                && !link.platform
                && (!has_any_optional
                    || ((!has_groups || view.get::<CollisionGroups>().is_none())
                        && (!has_character || view.get::<CharacterController>().is_none())
                        && (!has_platform || view.get::<CharacterPlatform>().is_none())))
                && same_transform_bits(local, &link.last_local)
                && same_rigid_body_bits(config, &link.config)
                && collider.sensor == link.collider_config.sensor
                && collider.shape == link.collider_config.shape
                && if link.mesh_config.is_some() {
                    has_trimesh
                        && link.geom_stamp.matches_mesh(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<TriMeshCollider>(handle),
                        )
                } else {
                    !has_trimesh || view.get::<TriMeshCollider>().is_none()
                }
                && if link.terrain_config.is_some() {
                    has_terrain
                        && link.geom_stamp.matches_terrain(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<Terrain>(handle),
                        )
                } else {
                    !has_terrain || view.get::<Terrain>().is_none()
                }
                && if link.convex_config.is_some() {
                    has_convex
                        && link.geom_stamp.matches_convex(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<ConvexCollider>(handle),
                        )
                } else {
                    !has_convex || view.get::<ConvexCollider>().is_none()
                }
                && if link.compound_config.is_some() {
                    has_compound
                        && link.geom_stamp.matches_compound(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<CompoundCollider>(handle),
                        )
                } else {
                    !has_compound || view.get::<CompoundCollider>().is_none()
                }
            {
                continue;
            }

            let parent = if link.parent_matrix.is_none() {
                None
            } else {
                physical_parent_for_view(world, &view)?
            };
            let transform: std::borrow::Cow<'_, Transform> =
                if &link.last_local == local && link.parent_matrix.as_deref() == parent.as_ref() {
                    std::borrow::Cow::Borrowed(&link.last_transform)
                } else if parent.is_none() {
                    std::borrow::Cow::Borrowed(local)
                } else {
                    std::borrow::Cow::Owned(physical_world_transform(local, parent)?)
                };
            let generation = link.generation;
            let mesh = if has_trimesh {
                view.get::<TriMeshCollider>()
            } else {
                None
            };
            let terrain = if has_terrain {
                view.get::<Terrain>().map(|t| &t.0)
            } else {
                None
            };
            let convex = if has_convex {
                view.get::<ConvexCollider>()
            } else {
                None
            };
            let compound = if has_compound {
                view.get::<CompoundCollider>()
            } else {
                None
            };
            let groups = if has_groups {
                view.get::<CollisionGroups>()
            } else {
                None
            };
            let character = has_character && view.get::<CharacterController>().is_some();
            let platform_policy = if has_platform {
                view.get::<CharacterPlatform>()
            } else {
                None
            };
            let platform = platform_policy.is_some();
            let mesh_tick = if mesh.is_some() {
                world.component_last_changed_by_handle::<TriMeshCollider>(handle)
            } else {
                None
            };
            let terrain_tick = if terrain.is_some() {
                world.component_last_changed_by_handle::<Terrain>(handle)
            } else {
                None
            };
            let convex_tick = if convex.is_some() {
                world.component_last_changed_by_handle::<ConvexCollider>(handle)
            } else {
                None
            };
            let compound_tick = if compound.is_some() {
                world.component_last_changed_by_handle::<CompoundCollider>(handle)
            } else {
                None
            };
            let mesh_same = if link.mesh_config.is_some() {
                link.geom_stamp
                    .matches_mesh(swap_epoch, ecs_tick, mesh_tick)
                    || link.mesh_config.as_deref() == mesh
            } else {
                mesh.is_none()
            };
            let terrain_same = if link.terrain_config.is_some() {
                link.geom_stamp
                    .matches_terrain(swap_epoch, ecs_tick, terrain_tick)
                    || link.terrain_config.as_deref() == terrain
            } else {
                terrain.is_none()
            };
            let convex_same = if link.convex_config.is_some() {
                link.geom_stamp
                    .matches_convex(swap_epoch, ecs_tick, convex_tick)
                    || link.convex_config.as_deref() == convex
            } else {
                convex.is_none()
            };
            let compound_same = if link.compound_config.is_some() {
                link.geom_stamp
                    .matches_compound(swap_epoch, ecs_tick, compound_tick)
                    || link.compound_config.as_deref() == compound
            } else {
                compound.is_none()
            };
            let rebuild = link.last_transform.scale != transform.scale
                || link.config.kind != config.kind
                || link.config.mass != config.mass
                || link.config.gravity_scale != config.gravity_scale
                || &link.collider_config != collider
                || !mesh_same
                || !terrain_same
                || !convex_same
                || !compound_same
                || link.groups_config.as_deref() != groups
                || link.character != character
                || link.platform != platform;
            if !rebuild {
                if link.mesh_config.is_some() {
                    link.geom_stamp.record_mesh(swap_epoch, ecs_tick, mesh_tick);
                }
                if link.terrain_config.is_some() {
                    link.geom_stamp
                        .record_terrain(swap_epoch, ecs_tick, terrain_tick);
                }
                if link.convex_config.is_some() {
                    link.geom_stamp
                        .record_convex(swap_epoch, ecs_tick, convex_tick);
                }
                if link.compound_config.is_some() {
                    link.geom_stamp
                        .record_compound(swap_epoch, ecs_tick, compound_tick);
                }
            }
            if rebuild || link.validated_shape.0.is_none() {
                geometry::validate_shape(
                    config,
                    collider,
                    transform.as_ref(),
                    mesh,
                    convex,
                    compound,
                    terrain,
                )?;
            }
            if rebuild {
                let (nv, nt, np) = PhysicsState::geom_counts(mesh, convex, compound);
                add_v += nv;
                add_t += nt;
                add_p += np;
                let (ov, ot, op) = PhysicsState::link_geom_counts(link);
                sub_v += ov;
                sub_t += ot;
                sub_p += op;
                rebuilds.push(RebuildBody3d {
                    id: view.id().to_owned(),
                    handle,
                    generation,
                    transform: transform.into_owned(),
                    local: local.clone(),
                    parent,
                    config: config.clone(),
                    collider: collider.clone(),
                    mesh: mesh.cloned(),
                    terrain: terrain.cloned().map(Box::new),
                    convex: convex.cloned(),
                    compound: compound.cloned(),
                    groups: groups.cloned(),
                    character,
                    platform,
                    platform_policy: platform_policy.cloned(),
                });
            } else {
                let transform_changed =
                    !same_transform_bits(transform.as_ref(), &link.last_transform);
                let config_changed = !same_rigid_body_bits(config, &link.config);
                let policy_changed = platform_policy != link.platform_policy.as_deref();
                let local_changed = !same_transform_bits(local, &link.last_local);
                let parent_changed = parent.as_ref() != link.parent_matrix.as_deref();
                let needs_shape_proof = link.validated_shape.0.is_none();
                if transform_changed
                    || config_changed
                    || policy_changed
                    || local_changed
                    || parent_changed
                    || needs_shape_proof
                {
                    updates.push(UpdateBody3d {
                        handle,
                        link_idx,
                        transform: transform_changed.then(|| transform.into_owned()),
                        local: local_changed.then(|| local.clone()),
                        parent: parent_changed.then_some(parent),
                        config: config_changed.then(|| config.clone()),
                        character,
                        platform,
                        platform_policy: policy_changed.then(|| platform_policy.cloned()),
                    });
                }
            }
        }
        if !rebuilds.is_empty() {
            let next_vertices = (physics.cached_world_vertices - sub_v) + add_v;
            let next_triangles = (physics.cached_world_triangles - sub_t) + add_t;
            let next_points = (physics.cached_world_points - sub_p) + add_p;
            geometry::validate_total(next_vertices, next_triangles, next_points)?;
        }
        Ok(true)
    })();

    let scanned_bodies = dirty_links.len();
    let handled = match collect_result {
        Ok(true) => true,
        Ok(false) => {
            cap_vec_3d(&mut dirty_links, MAX_SCRATCH_CAP_3D);
            cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
            cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
            cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
            SIMULATION_SCRATCH_3D.with(|cell| {
                if let Ok(mut s) = cell.try_borrow_mut() {
                    s.reconcile_dirty_links = dirty_links;
                    s.reconcile_removed = removed;
                    s.reconcile_rebuilds = rebuilds;
                    s.reconcile_updates = updates;
                }
            });
            return Ok(false);
        }
        Err(err) => {
            cap_vec_3d(&mut dirty_links, MAX_SCRATCH_CAP_3D);
            cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
            cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
            cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
            SIMULATION_SCRATCH_3D.with(|cell| {
                if let Ok(mut s) = cell.try_borrow_mut() {
                    s.reconcile_dirty_links = dirty_links;
                    s.reconcile_removed = removed;
                    s.reconcile_rebuilds = rebuilds;
                    s.reconcile_updates = updates;
                }
            });
            return Err(err);
        }
    };
    debug_assert!(handled);

    let validate_res: Result<(), String> = (|| {
        if need_motion_settings {
            motion_settings::validate_world(world)?;
        }
        if need_mass_properties {
            mass_properties::validate_world(world)?;
        }
        if need_material {
            material::validate_world(world)?;
        }
        if need_vehicle {
            vehicle::validate_world(world)?;
        }
        if need_character {
            character::validate_world(world)?;
        }
        if need_character_push {
            character_push::validate_world(world)?;
        }
        if need_platform {
            platform::validate_world(world)?;
        }
        if need_joints {
            joints::validate_world(world)?;
        }
        Ok(())
    })();
    if let Err(err) = validate_res {
        cap_vec_3d(&mut dirty_links, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
        SIMULATION_SCRATCH_3D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.reconcile_dirty_links = dirty_links;
                s.reconcile_removed = removed;
                s.reconcile_rebuilds = rebuilds;
                s.reconcile_updates = updates;
            }
        });
        return Err(err);
    }

    let apply_res =
        apply_reconcile_changes(world, intent, &mut removed, &mut rebuilds, &mut updates);
    cap_vec_3d(&mut dirty_links, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.reconcile_dirty_links = dirty_links;
            s.reconcile_removed = removed;
            s.reconcile_rebuilds = rebuilds;
            s.reconcile_updates = updates;
        }
    });
    let (structural_change, legacy_material_dirty) = apply_res?;
    if structural_change {
        sync_physics_handles(world);
        if has_motion_settings {
            need_motion_settings = true;
        }
        if has_mass_properties {
            need_mass_properties = true;
        }
        if has_physics_material {
            need_material = true;
        }
        if has_joints {
            need_joints = true;
        }
        if has_activation {
            need_activation = true;
        }
    }
    if need_motion_settings {
        motion_settings::reconcile(world)?;
    }
    if need_mass_properties {
        mass_properties::reconcile(world)?;
    }
    if need_material || legacy_material_dirty {
        material::reconcile(world, legacy_material_dirty)?;
    }
    if structural_change {
        collision_exceptions::reconcile(world)?;
    }
    if world
        .resource::<PhysicsState>()
        .is_some_and(|p| !p.collider_index_valid)
        && let Some(physics) = world.resource_mut::<PhysicsState>()
    {
        physics.ensure_collider_index();
    }
    if need_activation {
        apply_activation(world);
    }
    if need_joints {
        joints_backend::reconcile_validated(world)?;
        sync_physics_handles(world);
    }
    character_motion::validate_live(world)?;
    stamp_reconciled(world);
    #[cfg(test)]
    {
        INCREMENTAL_RECONCILE_CALLS_3D.with(|c| c.set(c.get() + 1));
        INCREMENTAL_RECONCILE_BODIES_3D.with(|c| c.set(c.get() + scanned_bodies));
    }
    let _ = scanned_bodies;
    Ok(true)
}

pub(crate) fn reconcile(world: &mut EngineWorld, intent: ReconcileIntent) -> Result<(), String> {
    #[cfg(test)]
    let force_full = FORCE_FULL_RECONCILE_3D.with(std::cell::Cell::get);
    #[cfg(not(test))]
    let force_full = false;
    if !force_full {
        let plan = world
            .resource::<PhysicsState>()
            .map_or(ReconcilePlan::Full, |physics| physics.reconcile_plan(world));
        match plan {
            ReconcilePlan::Skip => {
                character_motion::validate_live(world)?;
                character_push::validate_world(world)?;
                motion_settings::reconcile(world)?;
                #[cfg(test)]
                FAST_SKIP_RECONCILE_CALLS_3D.with(|c| c.set(c.get() + 1));
                return Ok(());
            }
            ReconcilePlan::Incremental { since_epoch } => {
                if try_reconcile_incremental(world, intent, since_epoch)? {
                    return Ok(());
                }
            }
            ReconcilePlan::Full => {}
        }
    }
    #[cfg(test)]
    FULL_RECONCILE_CALLS_3D.with(|c| c.set(c.get() + 1));
    motion_settings::validate_world(world)?;
    mass_properties::validate_world(world)?;
    material::validate_world(world)?;
    vehicle::validate_world(world)?;
    geometry::validate_world_non_body_checks(world)?;
    character::validate_world(world)?;
    platform::validate_world(world)?;
    joints::validate_world(world)?;
    let has_trimesh = world.has_component_type::<TriMeshCollider>();
    let has_terrain = world.has_component_type::<Terrain>();
    let has_convex = world.has_component_type::<ConvexCollider>();
    let has_compound = world.has_component_type::<CompoundCollider>();
    let has_groups = world.has_component_type::<CollisionGroups>();
    let has_character = world.has_component_type::<CharacterController>();
    let has_platform = world.has_component_type::<CharacterPlatform>();
    if !world.has_component_type::<RigidBody>()
        && !has_trimesh
        && !has_terrain
        && !has_convex
        && !has_compound
        && !has_groups
        && !has_character
        && !has_platform
        && world
            .resource::<PhysicsState>()
            .is_some_and(|s| s.links.is_empty())
    {
        motion_settings::reconcile(world)?;
        mass_properties::reconcile(world)?;
        material::reconcile(world, false)?;
        collision_exceptions::reconcile(world)?;
        apply_activation(world);
        let joint_res = joints_backend::reconcile_validated(world);
        if joint_res.is_ok() {
            let p_epoch = world.presentation_epoch();
            let r_epoch = world.presentation_reset_epoch();
            let needs_epoch_update = world.resource::<PhysicsState>().is_some_and(|p| {
                !p.reconcile_epoch_valid
                    || p.reconcile_presentation_epoch != p_epoch
                    || p.reconcile_reset_epoch != r_epoch
                    || !p.geom_totals_valid
                    || !p.collider_index_valid
            });
            if needs_epoch_update && let Some(physics) = world.resource_mut::<PhysicsState>() {
                physics.ensure_geom_totals();
                physics.ensure_collider_index();
                physics.reconcile_presentation_epoch = p_epoch;
                physics.reconcile_reset_epoch = r_epoch;
                physics.reconcile_epoch_valid = true;
            }
            stamp_reconciled(world);
        }
        return joint_res;
    }
    sync_physics_handles(world);
    if world
        .resource::<PhysicsState>()
        .is_some_and(|p| !p.geom_totals_valid)
        && let Some(physics) = world.resource_mut::<PhysicsState>()
    {
        physics.ensure_geom_totals();
    }
    let (mut removed, mut rebuilds, mut updates) = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.reconcile_removed),
                    std::mem::take(&mut s.reconcile_rebuilds),
                    std::mem::take(&mut s.reconcile_updates),
                )
            })
            .unwrap_or_default()
    });
    removed.clear();
    rebuilds.clear();
    updates.clear();
    let mut handles_drifted = false;
    let mut any_parented = false;
    let collect_result: Result<(), String> = (|| {
        let physics = world
            .resource::<PhysicsState>()
            .ok_or("Physics plugin resource missing")?;
        let epoch_matches = physics.reconcile_epoch_valid
            && world.presentation_epoch() == physics.reconcile_presentation_epoch
            && world.presentation_reset_epoch() == physics.reconcile_reset_epoch
            && physics.links.is_handle_index_valid();
        let has_any_optional = has_trimesh
            || has_terrain
            || has_convex
            || has_compound
            || has_groups
            || has_character
            || has_platform;
        let swap_epoch = world.world_mutation_stamp().swap_epoch();
        let ecs_tick = world.ecs_change_tick();
        let mut matched_links = 0usize;
        let mut body_count = 0usize;
        let (mut add_v, mut add_t, mut add_p) = (0usize, 0usize, 0usize);
        let (mut sub_v, mut sub_t, mut sub_p) = (0usize, 0usize, 0usize);
        for (view, config) in world.iter_views_with::<RigidBody>() {
            body_count += 1;
            if body_count > MAX_BODIES {
                return Err(format!("At most {MAX_BODIES} rigid bodies are supported"));
            }
            let handle = view.handle();
            let id = view.id();
            let local = view
                .get::<Transform>()
                .ok_or("Rigid body missing transform")?;
            let (existing_idx, trusted_hit) = if epoch_matches {
                if let Some(i) = physics.links.index_by_handle_trusted(handle) {
                    (Some(i), true)
                } else {
                    (physics.links.index_by_handle_checked(handle, id), false)
                }
            } else {
                (physics.links.index_by_handle_checked(handle, id), false)
            };
            let existing = existing_idx.map(|i| {
                let entry = &physics.links.entries()[i];
                if !trusted_hit && entry.handle != Some(handle) {
                    handles_drifted = true;
                }
                &entry.value
            });
            if existing.is_some() {
                matched_links += 1;
            }
            let collider = view
                .get::<Collider>()
                .ok_or("Rigid body missing collider")?;
            // Fast path for static / sleeping unchanged primitive AND complex bodies:
            // when topology epoch matches and all authored components are bit-identical
            // (with complex geometry proven unchanged via per-component change ticks),
            // skip generation lookup, parent resolution, deep Vec comparisons, and
            // shape re-validation.
            if trusted_hit
                && let Some(link) = existing
                && link.local_matches_world
                && link.parent_matrix.is_none()
                && link.validated_shape.0.is_some()
                && link.groups_config.is_none()
                && !link.character
                && !link.platform
                && (!has_any_optional
                    || ((!has_groups || view.get::<CollisionGroups>().is_none())
                        && (!has_character || view.get::<CharacterController>().is_none())
                        && (!has_platform || view.get::<CharacterPlatform>().is_none())))
                && same_transform_bits(local, &link.last_local)
                && same_rigid_body_bits(config, &link.config)
                && collider.sensor == link.collider_config.sensor
                && collider.shape == link.collider_config.shape
                && if link.mesh_config.is_some() {
                    has_trimesh
                        && link.geom_stamp.matches_mesh(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<TriMeshCollider>(handle),
                        )
                } else {
                    !has_trimesh || view.get::<TriMeshCollider>().is_none()
                }
                && if link.terrain_config.is_some() {
                    has_terrain
                        && link.geom_stamp.matches_terrain(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<Terrain>(handle),
                        )
                } else {
                    !has_terrain || view.get::<Terrain>().is_none()
                }
                && if link.convex_config.is_some() {
                    has_convex
                        && link.geom_stamp.matches_convex(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<ConvexCollider>(handle),
                        )
                } else {
                    !has_convex || view.get::<ConvexCollider>().is_none()
                }
                && if link.compound_config.is_some() {
                    has_compound
                        && link.geom_stamp.matches_compound(
                            swap_epoch,
                            ecs_tick,
                            world.component_last_changed_by_handle::<CompoundCollider>(handle),
                        )
                } else {
                    !has_compound || view.get::<CompoundCollider>().is_none()
                }
            {
                continue;
            }
            let parent = if trusted_hit && existing.is_some_and(|l| l.parent_matrix.is_none()) {
                None
            } else {
                physical_parent_for_view(world, &view)?
            };
            if parent.is_some() {
                any_parented = true;
            }
            let transform: std::borrow::Cow<'_, Transform> = if let Some(previous) = existing
                .filter(|link| {
                    &link.last_local == local && link.parent_matrix.as_deref() == parent.as_ref()
                }) {
                std::borrow::Cow::Borrowed(&previous.last_transform)
            } else if parent.is_none() {
                std::borrow::Cow::Borrowed(local)
            } else {
                std::borrow::Cow::Owned(physical_world_transform(local, parent)?)
            };
            let generation = if trusted_hit {
                existing.unwrap().generation
            } else {
                view.generation()
            };
            let mesh = if has_trimesh {
                view.get::<TriMeshCollider>()
            } else {
                None
            };
            let terrain = if has_terrain {
                view.get::<Terrain>().map(|t| &t.0)
            } else {
                None
            };
            let convex = if has_convex {
                view.get::<ConvexCollider>()
            } else {
                None
            };
            let compound = if has_compound {
                view.get::<CompoundCollider>()
            } else {
                None
            };
            let groups = if has_groups {
                view.get::<CollisionGroups>()
            } else {
                None
            };
            let character = has_character && view.get::<CharacterController>().is_some();
            let platform_policy = if has_platform {
                view.get::<CharacterPlatform>()
            } else {
                None
            };
            let platform = platform_policy.is_some();
            let mesh_tick = if mesh.is_some() {
                world.component_last_changed_by_handle::<TriMeshCollider>(handle)
            } else {
                None
            };
            let terrain_tick = if terrain.is_some() {
                world.component_last_changed_by_handle::<Terrain>(handle)
            } else {
                None
            };
            let convex_tick = if convex.is_some() {
                world.component_last_changed_by_handle::<ConvexCollider>(handle)
            } else {
                None
            };
            let compound_tick = if compound.is_some() {
                world.component_last_changed_by_handle::<CompoundCollider>(handle)
            } else {
                None
            };
            let rebuild = existing.is_none_or(|link| {
                let mesh_same = if link.mesh_config.is_some() {
                    link.geom_stamp
                        .matches_mesh(swap_epoch, ecs_tick, mesh_tick)
                        || link.mesh_config.as_deref() == mesh
                } else {
                    mesh.is_none()
                };
                let terrain_same = if link.terrain_config.is_some() {
                    link.geom_stamp
                        .matches_terrain(swap_epoch, ecs_tick, terrain_tick)
                        || link.terrain_config.as_deref() == terrain
                } else {
                    terrain.is_none()
                };
                let convex_same = if link.convex_config.is_some() {
                    link.geom_stamp
                        .matches_convex(swap_epoch, ecs_tick, convex_tick)
                        || link.convex_config.as_deref() == convex
                } else {
                    convex.is_none()
                };
                let compound_same = if link.compound_config.is_some() {
                    link.geom_stamp
                        .matches_compound(swap_epoch, ecs_tick, compound_tick)
                        || link.compound_config.as_deref() == compound
                } else {
                    compound.is_none()
                };
                link.generation != generation
                    || link.last_transform.scale != transform.scale
                    || link.config.kind != config.kind
                    || link.config.mass != config.mass
                    || link.config.gravity_scale != config.gravity_scale
                    || &link.collider_config != collider
                    || !mesh_same
                    || !terrain_same
                    || !convex_same
                    || !compound_same
                    || link.groups_config.as_deref() != groups
                    || link.character != character
                    || link.platform != platform
            });
            if !rebuild && let Some(link) = existing {
                if link.mesh_config.is_some() {
                    link.geom_stamp.record_mesh(swap_epoch, ecs_tick, mesh_tick);
                }
                if link.terrain_config.is_some() {
                    link.geom_stamp
                        .record_terrain(swap_epoch, ecs_tick, terrain_tick);
                }
                if link.convex_config.is_some() {
                    link.geom_stamp
                        .record_convex(swap_epoch, ecs_tick, convex_tick);
                }
                if link.compound_config.is_some() {
                    link.geom_stamp
                        .record_compound(swap_epoch, ecs_tick, compound_tick);
                }
            }
            if rebuild || existing.is_none_or(|link| link.validated_shape.0.is_none()) {
                geometry::validate_shape(
                    config,
                    collider,
                    transform.as_ref(),
                    mesh,
                    convex,
                    compound,
                    terrain,
                )?;
            }
            if rebuild {
                let (nv, nt, np) = PhysicsState::geom_counts(mesh, convex, compound);
                add_v += nv;
                add_t += nt;
                add_p += np;
                if let Some(old) = existing {
                    let (ov, ot, op) = PhysicsState::link_geom_counts(old);
                    sub_v += ov;
                    sub_t += ot;
                    sub_p += op;
                }
                rebuilds.push(RebuildBody3d {
                    id: id.to_owned(),
                    handle,
                    generation,
                    transform: transform.into_owned(),
                    local: local.clone(),
                    parent,
                    config: config.clone(),
                    collider: collider.clone(),
                    mesh: mesh.cloned(),
                    terrain: terrain.cloned().map(Box::new),
                    convex: convex.cloned(),
                    compound: compound.cloned(),
                    groups: groups.cloned(),
                    character,
                    platform,
                    platform_policy: platform_policy.cloned(),
                });
            } else {
                let link = existing.unwrap();
                let link_idx = existing_idx.unwrap();
                let transform_changed =
                    !same_transform_bits(transform.as_ref(), &link.last_transform);
                let config_changed = !same_rigid_body_bits(config, &link.config);
                let policy_changed = platform_policy != link.platform_policy.as_deref();
                let local_changed = !same_transform_bits(local, &link.last_local);
                let parent_changed = parent.as_ref() != link.parent_matrix.as_deref();
                let needs_shape_proof = link.validated_shape.0.is_none();
                if transform_changed
                    || config_changed
                    || policy_changed
                    || local_changed
                    || parent_changed
                    || needs_shape_proof
                {
                    updates.push(UpdateBody3d {
                        handle,
                        link_idx,
                        transform: transform_changed.then(|| transform.into_owned()),
                        local: local_changed.then(|| local.clone()),
                        parent: parent_changed.then_some(parent),
                        config: config_changed.then(|| config.clone()),
                        character,
                        platform,
                        platform_policy: policy_changed.then(|| platform_policy.cloned()),
                    });
                }
            }
        }
        if matched_links != physics.links.len() {
            removed.extend(
                physics
                    .links
                    .entries()
                    .iter()
                    .filter(|entry| {
                        let live_by_handle = entry.handle.is_some_and(|h| {
                            world.entity_id(h) == Some(entry.id.as_str())
                                && world.get_by_handle::<RigidBody>(h).is_some()
                        });
                        !live_by_handle && world.get::<RigidBody>(&entry.id).is_none()
                    })
                    .map(|entry| entry.id.clone()),
            );
            for id in &removed {
                if let Some(old) = physics.links.get(id) {
                    let (ov, ot, op) = PhysicsState::link_geom_counts(old);
                    sub_v += ov;
                    sub_t += ot;
                    sub_p += op;
                }
            }
        }
        let next_vertices = (physics.cached_world_vertices - sub_v) + add_v;
        let next_triangles = (physics.cached_world_triangles - sub_t) + add_t;
        let next_points = (physics.cached_world_points - sub_p) + add_p;
        geometry::validate_total(next_vertices, next_triangles, next_points)?;
        Ok(())
    })();
    if let Err(err) = collect_result {
        cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
        SIMULATION_SCRATCH_3D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.reconcile_removed = removed;
                s.reconcile_rebuilds = rebuilds;
                s.reconcile_updates = updates;
            }
        });
        return Err(err);
    }
    if handles_drifted {
        if let Some(physics) = world.resource_mut::<PhysicsState>() {
            physics.links.invalidate_handles();
            physics.joints.invalidate_handles();
        }
        sync_physics_handles(world);
    }
    let apply_result =
        apply_reconcile_changes(world, intent, &mut removed, &mut rebuilds, &mut updates);
    cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.reconcile_removed = removed;
            s.reconcile_rebuilds = rebuilds;
            s.reconcile_updates = updates;
        }
    });
    let (_, legacy_material_dirty) = apply_result?;
    if world
        .resource::<PhysicsState>()
        .is_some_and(|p| p.has_parented_links != any_parented)
        && let Some(physics) = world.resource_mut::<PhysicsState>()
    {
        physics.has_parented_links = any_parented;
    }
    sync_physics_handles(world);
    motion_settings::reconcile(world)?;
    mass_properties::reconcile(world)?;
    material::reconcile(world, legacy_material_dirty)?;
    collision_exceptions::reconcile(world)?;
    if world
        .resource::<PhysicsState>()
        .is_some_and(|p| !p.collider_index_valid)
        && let Some(physics) = world.resource_mut::<PhysicsState>()
    {
        physics.ensure_collider_index();
    }
    apply_activation(world);
    let joint_res = joints_backend::reconcile_validated(world);
    sync_physics_handles(world);
    if joint_res.is_ok() {
        let p_epoch = world.presentation_epoch();
        let r_epoch = world.presentation_reset_epoch();
        let needs_epoch_update = world.resource::<PhysicsState>().is_some_and(|p| {
            !p.reconcile_epoch_valid
                || p.reconcile_presentation_epoch != p_epoch
                || p.reconcile_reset_epoch != r_epoch
        });
        if needs_epoch_update && let Some(physics) = world.resource_mut::<PhysicsState>() {
            physics.reconcile_presentation_epoch = p_epoch;
            physics.reconcile_reset_epoch = r_epoch;
            physics.reconcile_epoch_valid = true;
        }
        stamp_reconciled(world);
    }
    joint_res
}

/// Synchronize an atomic scene-layer edit without running startup or a physics
/// tick. Persistent solver clocks, surviving contacts and motion receipts remain.
pub(crate) fn reconcile_layers(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    vehicle::initialize(world)?;
    character_push::initialize(world)?;
    reconcile(world, ReconcileIntent::ImmediatePose)?;
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    physics.invalidate_live_validation();
    physics.contacts_synced_live = false;
    physics.writeback_synced = false;
    physics.pending_removed_contacts.clear();
    physics.pending_removed_sensors.clear();
    physics
        .world
        .bodies
        .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
    physics.invalidate_query_cache();
    physics.invalidate_character_cache();
    joints_backend::publish_status(world)?;
    stamp_reconciled(world);
    Ok(())
}

pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    vehicle::initialize(world)?;
    character_push::initialize(world)?;
    reconcile(world, ReconcileIntent::ImmediatePose)?;
    if let Some(physics) = world.resource_mut::<PhysicsState>() {
        physics.pending_removed_contacts.clear();
        physics.pending_removed_sensors.clear();
    }
    joints_backend::publish_status(world)?;
    stamp_reconciled(world);
    Ok(())
}

/// Reads the live Rapier angular velocity `[wx, wy, wz]` (rad/s) of a linked 3D rigid body.
pub fn body_angular_velocity(world: &EngineWorld, entity_id: &str) -> Option<[f32; 3]> {
    let physics = world.resource::<PhysicsState>()?;
    let link = physics.links.get(entity_id)?;
    let body = physics.world.bodies.get(link.body)?;
    Some(body.angvel().to_array())
}

/// Synchronizes Rapier `PhysicsState` in place after compact network reconciliation patches
/// ECS components (`Transform`, `RigidBody`, `CharacterPlatform`, `CharacterMotor`,
/// `CharacterRide`) onto a restored [`engine_core::FastSnapshot`].
///
/// Existing Rapier body/collider handles, solver warmstarts, contacts, and ride attachments
/// are preserved while body poses, collider poses, linear/angular velocities, and transient
/// caches are brought strictly into agreement with the patched ECS state.
pub fn sync_patched_physics(
    world: &mut EngineWorld,
    dynamic_angular_velocities: &[(&str, [f32; 3])],
) -> Result<(), String> {
    if world.resource::<PhysicsState>().is_none() {
        return Ok(());
    }
    for &(_, angvel) in dynamic_angular_velocities {
        if angvel
            .iter()
            .any(|v| !crate::finite_range(*v, -1000., 1000.))
        {
            return Err(
                "Patched dynamic angular velocity must be finite within +/-1000 rad/s".into(),
            );
        }
    }
    reconcile(world, ReconcileIntent::ImmediatePose)?;
    {
        let physics = world
            .resource_mut::<PhysicsState>()
            .ok_or("Missing physics state")?;
        for &(id, angvel) in dynamic_angular_velocities {
            if let Some(link) = physics.links.get(id)
                && link.config.kind == "dynamic"
            {
                let body_handle = link.body;
                let body = &mut physics.world.bodies[body_handle];
                let next = Vector::from_array(angvel);
                if body.angvel() != next {
                    body.set_angvel(next, true);
                    physics.mark_body_dirty(body_handle);
                }
            }
        }
        // Keep any existing CharacterMotion receipt endpoint aligned with a patched pose.
        for entry in physics.links.entries_mut() {
            let link = &mut entry.value;
            if let Some(receipt) = link.motion_receipt.as_deref_mut()
                && (receipt.end_translation != link.last_transform.translation
                    || receipt.end_rotation != link.last_transform.rotation)
            {
                receipt.end_translation = link.last_transform.translation;
                receipt.end_rotation = link.last_transform.rotation;
            }
        }
        physics
            .world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
        physics.invalidate_query_cache();
        physics.invalidate_character_cache();
        physics.invalidate_live_validation();
        physics.contacts_synced_live = false;
        physics.writeback_synced = false;
        crate::state::validate_state(physics)?;
    }
    crate::state::validate_restored_world(world)?;
    stamp_reconciled(world);
    Ok(())
}

pub(crate) fn apply_activation(world: &mut EngineWorld) {
    let has_activation = world.has_activation_overrides();
    if !has_activation && world.resource::<PhysicsState>().unwrap().all_links_enabled {
        return;
    }
    let mut all_enabled = true;
    let mut activity = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.activation_changes))
            .unwrap_or_default()
    });
    activity.clear();
    {
        let state = world.resource::<PhysicsState>().unwrap();
        for (idx, entry) in state.links.entries().iter().enumerate() {
            let link = &entry.value;
            let enabled = !has_activation
                || entry.handle.map_or_else(
                    || world.is_entity_active(&entry.id),
                    |h| {
                        world
                            .entity_view_by_handle(h)
                            .is_some_and(|v| v.is_active())
                    },
                );
            if !enabled {
                all_enabled = false;
            }
            let differs = enabled != link.enabled
                || state.world.bodies[link.body].is_enabled() != enabled
                || state.world.colliders[link.collider].is_enabled() != enabled;
            if differs {
                activity.push((idx, enabled));
            }
        }
    }
    if activity.is_empty() {
        cap_vec_3d(&mut activity, MAX_SCRATCH_CAP_3D);
        SIMULATION_SCRATCH_3D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.activation_changes = activity;
            }
        });
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.all_links_enabled = all_enabled;
        return;
    }
    let state = world.resource_mut::<PhysicsState>().unwrap();
    state.invalidate_query_cache();
    state.invalidate_character_cache();
    state.invalidate_live_validation();
    state.contacts_synced_live = false;
    for (idx, enabled) in activity.drain(..) {
        let link = &mut state.links.get_index_mut(idx).value;
        let body_handle = link.body;
        let changed = state.world.bodies[body_handle].is_enabled() != enabled
            || state.world.colliders[link.collider].is_enabled() != enabled;
        if state.world.bodies[body_handle].is_enabled() != enabled {
            state.world.bodies[body_handle].set_enabled(enabled);
        }
        if state.world.colliders[link.collider].is_enabled() != enabled {
            state.world.colliders[link.collider].set_enabled(enabled);
        }
        if changed {
            // Collider activation changes solver mass participation. Complete
            // this update at zero delta too, so saves have one canonical state.
            state.world.bodies[body_handle]
                .recompute_mass_properties_from_colliders(&state.world.colliders);
        }
        link.enabled = enabled;
        state.mark_body_dirty(body_handle);
    }
    state.all_links_enabled = all_enabled;
    cap_vec_3d(&mut activity, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.activation_changes = activity;
        }
    });
}
