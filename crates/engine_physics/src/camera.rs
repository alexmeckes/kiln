//! Optional integration: feature camera intent resolved against physical geometry.
//! The base physics and feature plugins remain independently installable.
use crate::{PhysicsState, sphere_cast};
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_features::{
    CAMERA_OBSTRUCTION_STATE, CameraObstructionState, FOLLOW_CAMERA, FOLLOW_CAMERA_STATE,
    FollowCamera, FollowCameraState,
};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CameraBackend {
    version: u32,
}

pub struct PhysicsCameraPlugin;
impl Plugin for PhysicsCameraPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let systems = builder.catalog()["systems"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for required in ["physics.step", "features.follow_camera"] {
            if !systems.iter().any(|system| system["name"] == required) {
                return Err(format!(
                    "Install PhysicsPlugin and FeaturesPlugin before PhysicsCameraPlugin (missing {required})"
                ));
            }
        }
        builder.register_resource(
            "engine.physics.camera_backend@1",
            CameraBackend { version: 1 },
            |value| {
                if value.version == 1 {
                    Ok(())
                } else {
                    Err("Unsupported physics camera backend".into())
                }
            },
        )?;
        builder.add_startup_system(
            SystemDescriptor::new("physics.camera.initialize")
                .after("physics.initialize")
                .after("features.initialize")
                .writes(CAMERA_OBSTRUCTION_STATE),
            update,
        )?;
        let mut obstruction = SystemDescriptor::new("physics.camera_obstruction")
            .after("physics.step")
            .after("features.follow_camera")
            .reads(engine_core::system_access::ENTITIES)
            .reads(crate::PHYSICS_STATE)
            .reads(FOLLOW_CAMERA)
            .reads(FOLLOW_CAMERA_STATE)
            .writes(CAMERA_OBSTRUCTION_STATE);
        if systems
            .iter()
            .any(|system| system["name"] == "features.camera_composition")
        {
            obstruction = obstruction.before("features.camera_composition");
        }
        builder.add_parallel_write_system_when(
            obstruction,
            |w, _| w.resource::<PhysicsState>().is_none() || w.has_component_type::<FollowCamera>(),
            update_parallel,
        )?;
        builder.add_restore_validator(validate_world);
        Ok(())
    }
}
fn resolve(world: &EngineWorld, id: &str) -> Result<Option<CameraObstructionState>, String> {
    let camera = world
        .get::<FollowCamera>(id)
        .ok_or("Camera definition is missing")?;
    let Some(config) = &camera.obstruction else {
        return Ok(None);
    };
    let state = world
        .get::<FollowCameraState>(id)
        .ok_or("Camera follow state is missing")?;
    // Match the renderer's documented orbit convention using portable glam math.
    let direction =
        Quat::from_rotation_y(state.yaw) * Quat::from_rotation_x(-state.pitch) * Vec3::Z;
    let hit = sphere_cast(
        world,
        state.target_position,
        direction.to_array(),
        camera.distance,
        config.radius,
        &config.exclude,
    )?;
    let safe = hit
        .as_ref()
        .map(|hit| (hit.distance - config.margin).max(0.))
        .unwrap_or(camera.distance);
    Ok(Some(CameraObstructionState {
        distance: safe.max(config.min_distance).min(camera.distance),
        hit: hit.map(|hit| hit.entity_id),
        minimum_limited: safe < config.min_distance,
    }))
}
fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if world.resource::<PhysicsState>().is_none() {
        return Err("PhysicsCameraPlugin requires PhysicsPlugin".into());
    }
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    for id in world.query::<FollowCamera>() {
        if let Some(resolved) = resolve(world, &id)? {
            world.insert(&id, resolved)?;
        }
    }
    Ok(())
}
fn resolve_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
) -> Result<Option<CameraObstructionState>, String> {
    let camera = world
        .get::<FollowCamera>(id)?
        .ok_or("Camera definition is missing")?;
    let Some(config) = &camera.obstruction else {
        return Ok(None);
    };
    let state = world
        .get::<FollowCameraState>(id)?
        .ok_or("Camera follow state is missing")?;
    let direction =
        Quat::from_rotation_y(state.yaw) * Quat::from_rotation_x(-state.pitch) * Vec3::Z;
    let hit = crate::queries::sphere_cast_read(
        world,
        state.target_position,
        direction.to_array(),
        camera.distance,
        config.radius,
        &config.exclude,
    )?;
    let safe = hit
        .as_ref()
        .map(|hit| (hit.distance - config.margin).max(0.))
        .unwrap_or(camera.distance);
    Ok(Some(CameraObstructionState {
        distance: safe.max(config.min_distance).min(camera.distance),
        hit: hit.map(|hit| hit.entity_id),
        minimum_limited: safe < config.min_distance,
    }))
}
fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if world.resource::<PhysicsState>()?.is_none() {
        return Err("PhysicsCameraPlugin requires PhysicsPlugin".into());
    }
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    for (handle, _) in world.iter_handles::<FollowCamera>()? {
        let Some(id) = world.entity_id(handle)? else {
            continue;
        };
        if let Some(resolved) = resolve_read(world, id)? {
            let unchanged = world
                .get_by_handle::<CameraObstructionState>(handle)?
                .is_some_and(|existing| existing == &resolved);
            if !unchanged {
                out.set_by_handle(handle, resolved)?;
            }
        }
    }
    Ok(())
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    for (view, _) in world.iter_views_with::<FollowCamera>() {
        // Absence is a coherent pending state for a camera/configuration added
        // after this tick's bridge system. The view uses authored distance until
        // the next update. Existing derived state must still agree exactly.
        let Some(saved) = view.get::<CameraObstructionState>() else {
            continue;
        };
        let id = view.id();
        if let Some(expected) = resolve(world, id)?
            && saved != &expected
        {
            return Err(format!(
                "Saved camera obstruction state disagrees with current camera/physics geometry: {id}"
            ));
        }
    }
    Ok(())
}
