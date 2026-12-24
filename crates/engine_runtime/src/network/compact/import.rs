//! Client-side compact world state patch application and Rapier 3D physics sync.

#[cfg(feature = "physics3d")]
use super::wrap_yaw;
use super::{
    CompactEntityState, CompactLayoutTable, CompactPlatformState, CompactRiderState,
    CompactWorldState, heading_yaw, normalize_quat,
};
use engine_core::{EngineWorld, Transform};

/// Applies a decoded [`CompactWorldState`] onto a restored [`EngineWorld`] at `state.tick`
/// and synchronizes Rapier 3D physics cleanly without breaking contacts or ride invariants.
pub(crate) fn apply_compact_state_to_world(
    world: &mut EngineWorld,
    state: &CompactWorldState,
    layout: &CompactLayoutTable,
) -> Result<(), String> {
    // 1. Patch platforms first so platform-relative riders observe authoritative deck poses.
    for platform in &state.platforms {
        let id = layout
            .entity_id(platform.entity_idx)
            .ok_or_else(|| format!("Unknown compact platform index {}", platform.entity_idx))?;
        apply_platform_patch(world, id, platform)?;
    }

    // 2. Patch riders (reconstructing world pose from platform-local foot + relative yaw).
    for rider in &state.riders {
        let id = layout
            .entity_id(rider.entity_idx)
            .ok_or_else(|| format!("Unknown compact rider index {}", rider.entity_idx))?;
        let platform_id = match rider.platform_idx {
            Some(pidx) => Some(
                layout
                    .entity_id(pidx)
                    .ok_or_else(|| format!("Unknown compact rider platform index {pidx}"))?,
            ),
            None => None,
        };
        apply_rider_patch(world, id, platform_id, rider)?;
    }

    // 3. Patch nearby dynamic entities and collect dynamic angular velocities for Rapier sync.
    let mut dynamic_angvels: Vec<(String, [f32; 3])> = Vec::new();
    for ent in &state.dynamic_entities {
        let id = layout
            .entity_id(ent.entity_idx)
            .ok_or_else(|| format!("Unknown compact entity index {}", ent.entity_idx))?;
        apply_dynamic_patch(world, id, ent, &mut dynamic_angvels)?;
    }

    // 4. Synchronize Rapier 3D physics bodies/colliders/caches cleanly in place.
    #[cfg(feature = "physics3d")]
    {
        let refs: Vec<(&str, [f32; 3])> = dynamic_angvels
            .iter()
            .map(|(id, av)| (id.as_str(), *av))
            .collect();
        engine_physics::sync_patched_physics(world, &refs)?;
    }
    #[cfg(not(feature = "physics3d"))]
    let _ = dynamic_angvels;

    Ok(())
}

fn apply_platform_patch(
    world: &mut EngineWorld,
    id: &str,
    patch: &CompactPlatformState,
) -> Result<(), String> {
    #[cfg(feature = "physics3d")]
    let (rot, is_tilting, is_rotating) = {
        let mut rot = normalize_quat(patch.rotation);
        let (is_tilting, is_rotating) = world
            .get::<engine_physics::CharacterPlatform>(id)
            .map_or((false, false), |p| (p.tilting, p.rotating));
        // Enforce exact upright/identity invariants on CharacterPlatform bodies so
        // smallest-three quantization never introduces a 1e-5 tilt that fails validation.
        if world.get::<engine_physics::CharacterPlatform>(id).is_some() {
            if !is_rotating && !is_tilting {
                rot = [0.0, 0.0, 0.0, 1.0];
            } else if is_rotating && !is_tilting {
                rot = upright_yaw_quat(rot);
            }
        }
        (rot, is_tilting, is_rotating)
    };
    #[cfg(not(feature = "physics3d"))]
    let rot = normalize_quat(patch.rotation);

    let local_t = world_to_local_pose(world, id, patch.position, rot)?;
    if let Some(t) = world.get_mut::<Transform>(id) {
        t.translation = local_t.translation;
        t.rotation = local_t.rotation;
    }

    #[cfg(feature = "physics3d")]
    {
        if !is_tilting && let Some(body) = world.get_mut::<engine_physics::RigidBody>(id) {
            body.velocity = patch.linear_velocity.unwrap_or([0.0; 3]);
        }
        if is_rotating
            && !is_tilting
            && let Some(plat) = world.get_mut::<engine_physics::CharacterPlatform>(id)
        {
            let yaw_speed = patch
                .angular_velocity
                .map_or(0.0, |av| av[1].clamp(-1.0, 1.0));
            plat.yaw_speed = yaw_speed;
        }
    }
    Ok(())
}

fn apply_rider_patch(
    world: &mut EngineWorld,
    id: &str,
    platform_id: Option<&str>,
    patch: &CompactRiderState,
) -> Result<(), String> {
    #[cfg(feature = "physics3d")]
    if world
        .get::<engine_physics::CharacterController>(id)
        .is_some()
    {
        let scale = world
            .world_transform(id)
            .ok()
            .or_else(|| world.get::<Transform>(id).cloned())
            .ok_or("Compact rider missing Transform")?
            .scale;

        let (world_pos, world_rot, plat_normal, plat_lifetime) = if let Some(pid) = platform_id {
            let plat_t = world.world_transform(pid)?;
            let plat_rot = glam::Quat::from_array(normalize_quat(plat_t.rotation));
            let world_foot = glam::Vec3::from_array(plat_t.translation)
                + plat_rot * glam::Vec3::from_array(patch.position);
            let foot_off = glam::Vec3::from_array(engine_physics::character_foot_offset(scale));
            let world_pos = (world_foot - foot_off).to_array();
            let world_yaw = heading_yaw(plat_t.rotation) + patch.yaw;
            let world_rot = glam::Quat::from_rotation_y(world_yaw).to_array();
            let normal = (plat_rot * glam::Vec3::Y).normalize_or_zero();
            let normal = if normal.length_squared() > 0.5 {
                normal.to_array()
            } else {
                [0.0, 1.0, 0.0]
            };
            (world_pos, world_rot, normal, world.entity_lifetime(pid))
        } else {
            let world_rot = glam::Quat::from_rotation_y(patch.yaw).to_array();
            (patch.position, world_rot, [0.0, 1.0, 0.0], None)
        };

        let local_t = world_to_local_pose(world, id, world_pos, world_rot)?;
        if let Some(t) = world.get_mut::<Transform>(id) {
            t.translation = local_t.translation;
            t.rotation = local_t.rotation;
        }

        if let Some(ride) = world.get_mut::<engine_physics::CharacterRide>(id) {
            ride.velocity = patch.ride_velocity.map(|v| v.clamp(-100.0, 100.0));
            ride.attachment = plat_lifetime.map(|platform| engine_physics::RideAttachment {
                platform,
                foot: patch.position,
                yaw: wrap_yaw(patch.yaw),
            });
        }

        if let Some(motor) = world.get_mut::<engine_physics::CharacterMotor>(id) {
            motor.grounded = patch.grounded;
            motor.vertical_velocity = patch.vertical_velocity.clamp(-1000.0, 1000.0);
            if patch.grounded {
                if let Some(pid) = platform_id {
                    motor.support = Some(pid.to_owned());
                }
                if glam::Vec3::from_array(motor.ground_normal).length_squared() < 0.5
                    || platform_id.is_some()
                {
                    motor.ground_normal = plat_normal;
                }
            } else {
                motor.support = None;
                motor.ground_normal = [0.0; 3];
            }
        }
        return Ok(());
    }

    // Non-physics rider (e.g., crew parented directly under a moving ship entity).
    let same_parent = platform_id.is_some() && world.parent(id) == platform_id;
    if same_parent || platform_id.is_none() {
        let rot = glam::Quat::from_rotation_y(patch.yaw).to_array();
        if let Some(t) = world.get_mut::<Transform>(id) {
            t.translation = patch.position;
            t.rotation = rot;
        }
    } else if let Some(pid) = platform_id {
        let plat_t = world.world_transform(pid)?;
        let plat_rot = glam::Quat::from_array(normalize_quat(plat_t.rotation));
        let world_pos = (glam::Vec3::from_array(plat_t.translation)
            + plat_rot * glam::Vec3::from_array(patch.position))
        .to_array();
        let world_yaw = heading_yaw(plat_t.rotation) + patch.yaw;
        let world_rot = glam::Quat::from_rotation_y(world_yaw).to_array();
        let local_t = world_to_local_pose(world, id, world_pos, world_rot)?;
        if let Some(t) = world.get_mut::<Transform>(id) {
            t.translation = local_t.translation;
            t.rotation = local_t.rotation;
        }
    }
    Ok(())
}

fn apply_dynamic_patch(
    world: &mut EngineWorld,
    id: &str,
    patch: &CompactEntityState,
    dynamic_angvels: &mut Vec<(String, [f32; 3])>,
) -> Result<(), String> {
    let rot = normalize_quat(patch.rotation);
    if let Some(t) = world.get_mut::<Transform>(id) {
        t.translation = patch.position;
        t.rotation = rot;
    }
    #[cfg(feature = "physics3d")]
    {
        if let Some(body) = world.get_mut::<engine_physics::RigidBody>(id)
            && body.kind != "fixed"
        {
            body.velocity = patch.linear_velocity.unwrap_or([0.0; 3]);
            if body.kind == "dynamic" {
                dynamic_angvels.push((id.to_owned(), patch.angular_velocity.unwrap_or([0.0; 3])));
            }
        }
    }
    #[cfg(not(feature = "physics3d"))]
    let _ = dynamic_angvels;
    Ok(())
}

fn world_to_local_pose(
    world: &EngineWorld,
    id: &str,
    world_pos: [f32; 3],
    world_rot: [f32; 4],
) -> Result<Transform, String> {
    let current = world
        .get::<Transform>(id)
        .ok_or("Compact patch target missing Transform")?;
    let Some(parent) = world.parent(id) else {
        return Ok(Transform {
            translation: world_pos,
            rotation: world_rot,
            scale: current.scale,
        });
    };
    let parent_mat = world.world_matrix(parent)?;
    let (_, parent_rot, _) = parent_mat.to_scale_rotation_translation();
    let local_pos = parent_mat
        .inverse()
        .transform_point3(glam::Vec3::from_array(world_pos))
        .to_array();
    let local_rot = (parent_rot.inverse() * glam::Quat::from_array(world_rot))
        .normalize()
        .to_array();
    Ok(Transform {
        translation: local_pos,
        rotation: local_rot,
        scale: current.scale,
    })
}

#[cfg(feature = "physics3d")]
#[inline]
fn upright_yaw_quat(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[1] * q[1] + q[3] * q[3];
    if len_sq.is_finite() && len_sq > 1e-8 {
        let inv = 1.0 / libm::sqrtf(len_sq);
        [0.0, q[1] * inv, 0.0, q[3] * inv]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}
