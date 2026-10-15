use engine_core::EngineBuilder;
use engine_features::{AudioPhysics2dQuery, AudioPhysicsHit};
use serde_json::json;

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.audio.physics2d@1",
        json!({"version":1,"scope":"completed_colliders","sensors":false,
            "maximum_rays":64,"maximum_colliders":2048,"endpoint_bias":0.0001}),
        AudioPhysics2dQuery {
            scope: "completed_colliders",
            sample: |world, ray| {
                // Query the completed solver cache without advancing or editing it.
                crate::ray_cast(
                    world,
                    &crate::RayQuery2d {
                        origin: [ray.origin[0], ray.origin[1]],
                        direction: [ray.direction[0], ray.direction[1]],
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
                        point: [hit.point[0], hit.point[1], 0.],
                        normal: [hit.normal[0], hit.normal[1], 0.],
                    })
                })
            },
        },
    )?;
    Ok(())
}
