use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{ParticleCollisionHit, ParticleCollisionQuery, ParticleQuery3d};
fn cast(
    world: &EngineWorld,
    ray: &ParticleCollisionQuery,
) -> Result<Option<ParticleCollisionHit>, String> {
    crate::filtered_ray_cast(
        world,
        &crate::RayQuery3d {
            origin: ray.origin,
            direction: ray.direction,
            max_distance: ray.distance,
            include_sensors: false,
            memberships: ray.memberships,
            filter: ray.filter,
            excluded_entities: vec![ray.excluded_entity.clone()],
        },
    )
    .map(|hit| {
        hit.map(|hit| ParticleCollisionHit {
            distance: hit.distance,
            normal: hit.normal,
        })
    })
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.particles.physics3d@1",
        serde_json::json!({"version":1,"point_sweeps":512,"sensors":false}),
        ParticleQuery3d { cast },
    )?;
    Ok(())
}
