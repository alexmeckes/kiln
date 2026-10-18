use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{ParticleCollisionHit, ParticleCollisionQuery, ParticleQuery2d};
fn cast(
    world: &EngineWorld,
    ray: &ParticleCollisionQuery,
) -> Result<Option<ParticleCollisionHit>, String> {
    crate::ray_cast(
        world,
        &crate::RayQuery2d {
            origin: [ray.origin[0], ray.origin[1]],
            direction: [ray.direction[0], ray.direction[1]],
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
            normal: [hit.normal[0], hit.normal[1], 0.],
        })
    })
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.particles.physics2d@1",
        serde_json::json!({"version":1,"point_sweeps":512,"sensors":false}),
        ParticleQuery2d { cast },
    )?;
    Ok(())
}
