//! Bounded physical queries with explicit stable entity exclusions.
use crate::PhysicsState;
use engine_core::EngineWorld;
use rapier3d::parry::{
    partitioning::{Bvh, BvhBuildStrategy},
    query::ShapeCastOptions,
};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SphereHit {
    pub entity_id: String,
    /// Center travel distance, not distance from the sphere's leading surface.
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
/// Sweep a sphere through nonsensor geometry. Initial overlaps return distance0.
/// The direction is normalized; exclusions name individual colliders, not subtrees.
/// Uses a derived BVH so queries work immediately after physics initialization and
/// never mutate contact/solver state. Bounds also apply to callers outside cameras.
pub fn sphere_cast(
    world: &EngineWorld,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
    radius: f32,
    excluded_ids: &[String],
) -> Result<Option<SphereHit>, String> {
    let origin = Vector::from_array(origin);
    let direction = Vector::from_array(direction);
    if !origin.is_finite()
        || origin.abs().max_element() > 100000.
        || !direction.is_finite()
        || !direction.length_squared().is_finite()
        || direction.length_squared() < 1e-12
        || !max_distance.is_finite()
        || !(0.0..=100000.).contains(&max_distance)
        || !radius.is_finite()
        || !(0.001..=1000.).contains(&radius)
        || excluded_ids.len() > 64
    {
        return Err("Sphere cast requires bounded finite origin/direction/distance/radius and at most64 exclusions".into());
    }
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("PhysicsPlugin is not installed")?;
    let excluded: Vec<_> = excluded_ids
        .iter()
        .filter_map(|id| physics.links.get(id).map(|link| link.collider))
        .collect();
    let bvh = Bvh::from_iter(
        BvhBuildStrategy::Binned,
        physics.links.values().map(|link| {
            (
                link.collider.into_raw_parts().0 as usize,
                physics.world.colliders[link.collider].compute_aabb(),
            )
        }),
    );
    let predicate = |handle, _: &Collider| !excluded.contains(&handle);
    let queries = QueryPipeline {
        dispatcher: physics.world.narrow_phase.query_dispatcher(),
        bvh: &bvh,
        bodies: &physics.world.bodies,
        colliders: &physics.world.colliders,
        filter: QueryFilter::default()
            .exclude_sensors()
            .predicate(&predicate),
    };
    let result = queries.cast_shape(
        &Pose::from_translation(origin),
        direction.normalize(),
        &Ball::new(radius),
        ShapeCastOptions {
            max_time_of_impact: max_distance,
            target_distance: 0.,
            stop_at_penetration: true,
            compute_impact_geometry_on_penetration: true,
        },
    );
    Ok(result.and_then(|(handle, hit)| {
        physics
            .links
            .iter()
            .find(|(_, link)| link.collider == handle)
            .map(|(id, _)| SphereHit {
                entity_id: id.clone(),
                distance: hit.time_of_impact,
                point: hit.witness1.to_array(),
                normal: hit.normal1.to_array(),
            })
    }))
}
