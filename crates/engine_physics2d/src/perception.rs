use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{PerceptionQuery2d, PerceptionRay};
use serde_json::json;

/// Minimum 2D perception ray batch size before fanning out across the persistent worker pool.
pub const PARALLEL_PERCEPTION_THRESHOLD2D: usize = crate::PARALLEL_QUERY_THRESHOLD2D;

fn blocked(world: &EngineWorld, ray: &PerceptionRay) -> Result<bool, String> {
    crate::queries::ray_intersects_borrowed(
        world,
        &crate::queries::BorrowedRay2d {
            origin: [ray.origin[0], ray.origin[1]],
            direction: [ray.direction[0], ray.direction[1]],
            max_distance: ray.max_distance,
            include_sensors: false,
            memberships: ray.memberships,
            filter: ray.filter,
            excluded_entities: &ray.excluded_entities,
        },
    )
}

/// Evaluates a batch of 2D perception occlusion rays against completed collider poses,
/// fanning out across the persistent worker pool when `rays.len() >= 16` with bit-exact
/// parity to sequential `blocked`.
pub fn perception_blocked_batch(
    world: &EngineWorld,
    rays: &[PerceptionRay],
) -> Result<Vec<bool>, String> {
    for ray in rays {
        if ray.excluded_entities.len() > crate::MAX_QUERY_EXCLUSIONS2D
            || ray.excluded_entities.iter().any(|id| !world.contains(id))
        {
            return Err(
                "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions"
                    .into(),
            );
        }
    }
    let scene = crate::QueryScene2d::from_world(world)?;
    if rays.len() < PARALLEL_PERCEPTION_THRESHOLD2D {
        return rays
            .iter()
            .map(|ray| {
                scene.ray_intersects_parts_unchecked(&crate::queries::BorrowedRay2d {
                    origin: [ray.origin[0], ray.origin[1]],
                    direction: [ray.direction[0], ray.direction[1]],
                    max_distance: ray.max_distance,
                    include_sensors: false,
                    memberships: ray.memberships,
                    filter: ray.filter,
                    excluded_entities: &ray.excluded_entities,
                })
            })
            .collect();
    }
    let mut results = vec![false; rays.len()];
    let min_chunk = (rays.len() / crate::parallel::worker_count()).max(4);
    crate::parallel::try_for_each_chunk_mut(&mut results, min_chunk, |base, chunk| {
        for (offset, slot) in chunk.iter_mut().enumerate() {
            let ray = &rays[base + offset];
            *slot = scene.ray_intersects_parts_unchecked(&crate::queries::BorrowedRay2d {
                origin: [ray.origin[0], ray.origin[1]],
                direction: [ray.direction[0], ray.direction[1]],
                max_distance: ray.max_distance,
                include_sensors: false,
                memberships: ray.memberships,
                filter: ray.filter,
                excluded_entities: &ray.excluded_entities,
            })?;
        }
        Ok::<(), String>(())
    })?;
    Ok(results)
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.perception.physics2d@1",
        json!({"version":1,"scope":"completed_colliders","sensors":false,
            "rays":4096,"endpoint_bias":0.0001}),
        PerceptionQuery2d {
            blocked,
            blocked_batch: perception_blocked_batch,
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BodyKind2d, COLLIDER2D, Collider2d, Physics2dPlugin, RIGID_BODY2D, RigidBody2d};
    use engine_core::Transform;
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    #[test]
    fn parallel_perception2d_blocked_batch_matches_sequential_exact() {
        let mut entities = BTreeMap::new();
        for i in 0..32usize {
            let id = format!("e1000000-0000-4000-8000-{i:012}");
            entities.insert(
                id,
                EntityDef {
                    label: "Wall".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [5., i as f32 * 3., 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Fixed,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "e1000000-0000-4000-9000-000000000000".into(),
            label: "Perception 2D batch parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let engine = builder.build(scene, 1).unwrap();
        let world = engine.world();

        let rays: Vec<PerceptionRay> = (0..48)
            .map(|i| PerceptionRay {
                origin: [
                    0.,
                    (i % 32) as f32 * 3. + if i % 3 == 0 { 0. } else { 1.4 },
                    0.,
                ],
                direction: [1., 0., 0.],
                max_distance: 10.,
                memberships: u32::MAX,
                filter: u32::MAX,
                excluded_entities: vec![],
            })
            .collect();
        let seq: Vec<bool> = rays.iter().map(|r| blocked(world, r).unwrap()).collect();
        let par = perception_blocked_batch(world, &rays).unwrap();
        assert_eq!(seq, par);
    }

    #[test]
    fn wave50_perception_blocked_and_batch_with_exclusions_match_ray_intersects() {
        let wall_a = "e2000000-0000-4000-8000-000000000001".to_string();
        let wall_b = "e2000000-0000-4000-8000-000000000002".to_string();
        let sensor = "e1000000-0000-4000-8000-000000000001".to_string();
        let target = "e3000000-0000-4000-8000-000000000001".to_string();
        let mut entities = BTreeMap::new();
        for (id, x) in [(&wall_a, 3.0), (&wall_b, 7.0)] {
            entities.insert(
                id.clone(),
                EntityDef {
                    label: "Wall".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [x, 0., 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Fixed,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                    ]),
                },
            );
        }
        for id in [&sensor, &target] {
            entities.insert(
                id.clone(),
                EntityDef {
                    label: "Marker".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "e2000000-0000-4000-9000-000000000000".into(),
            label: "Perception 2D exclusion parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let engine = builder.build(scene, 1).unwrap();
        let world = engine.world();

        let rays: Vec<PerceptionRay> = (0..20)
            .map(|i| PerceptionRay {
                origin: [0., 0., 0.],
                direction: [1., 0., 0.],
                max_distance: if i % 4 == 0 { 5.0 } else { 10.0 },
                memberships: u32::MAX,
                filter: u32::MAX,
                excluded_entities: match i % 4 {
                    0 => vec![sensor.clone(), target.clone(), wall_a.clone()],
                    1 => vec![
                        sensor.clone(),
                        target.clone(),
                        wall_a.clone(),
                        wall_b.clone(),
                    ],
                    2 => vec![sensor.clone(), target.clone()],
                    _ => vec![wall_b.clone()],
                },
            })
            .collect();
        let seq: Vec<bool> = rays.iter().map(|r| blocked(world, r).unwrap()).collect();
        let par = perception_blocked_batch(world, &rays).unwrap();
        let oracle: Vec<bool> = rays
            .iter()
            .map(|r| {
                crate::ray_intersects(
                    world,
                    &crate::RayQuery2d {
                        origin: [r.origin[0], r.origin[1]],
                        direction: [r.direction[0], r.direction[1]],
                        max_distance: r.max_distance,
                        include_sensors: false,
                        memberships: r.memberships,
                        filter: r.filter,
                        excluded_entities: r.excluded_entities.clone(),
                    },
                )
                .unwrap()
            })
            .collect();
        assert_eq!(seq, oracle);
        assert_eq!(par, oracle);
    }
}
