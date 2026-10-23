use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{PerceptionQuery3d, PerceptionRay};
use serde_json::json;
fn blocked(world: &EngineWorld, ray: &PerceptionRay) -> Result<bool, String> {
    crate::ray_intersects(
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
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.perception.physics3d@1",
        json!({"version":1,"scope":"completed_colliders","sensors":false,
            "rays":4096,"endpoint_bias":0.0001}),
        PerceptionQuery3d { blocked },
    )?;
    Ok(())
}
