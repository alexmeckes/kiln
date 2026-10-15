use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{PerceptionQuery2d, PerceptionRay};
use serde_json::json;
fn blocked(world: &EngineWorld, ray: &PerceptionRay) -> Result<bool, String> {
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
    .map(|hit| hit.is_some())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.perception.physics2d@1",
        json!({"version":1,"scope":"completed_colliders","sensors":false,
            "rays":4096,"endpoint_bias":0.0001}),
        PerceptionQuery2d { blocked },
    )?;
    Ok(())
}
