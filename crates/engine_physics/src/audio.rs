use engine_core::EngineBuilder;
use engine_features::{AudioPhysics3dQuery, AudioPhysicsHit};
use serde_json::json;

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.audio.physics3d@1",
        json!({"version":1,"scope":"completed_colliders","sensors":false,
            "maximum_rays":64,"maximum_colliders":2048,"endpoint_bias":0.0001}),
        AudioPhysics3dQuery {
            scope: "completed_colliders",
            sample: |world, ray| {
                // Query the completed solver cache without advancing or editing it.
                crate::filtered_ray_cast(
                    world,
                    &crate::RayQuery3d {
                        origin: ray.origin,
                        direction: ray.direction,
                        max_distance: ray.max_distance,
                        include_sensors: false,
                        memberships: ray.memberships,
                        filter: ray.filter,
                        excluded_entities: ray.excluded_entities.clone(),
                    },
                )
                .map(|hit| {
                    hit.map(|hit| AudioPhysicsHit {
                        entity: hit.entity_id,
                        distance: hit.distance,
                        point: hit.point,
                        normal: hit.normal,
                    })
                })
            },
        },
    )?;
    Ok(())
}
