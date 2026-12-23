use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{PerceptionQuery3d, PerceptionRay};
use serde_json::json;

/// Minimum perception ray batch size before fanning out across the persistent worker pool.
pub const PARALLEL_PERCEPTION_THRESHOLD3D: usize = crate::PARALLEL_QUERY_THRESHOLD3D;

fn to_ray_query(ray: &PerceptionRay) -> crate::RayQuery3d {
    crate::RayQuery3d {
        origin: ray.origin,
        direction: ray.direction,
        max_distance: ray.max_distance,
        include_sensors: false,
        memberships: ray.memberships,
        filter: ray.filter,
        excluded_entities: ray.excluded_entities.clone(),
    }
}

fn blocked(world: &EngineWorld, ray: &PerceptionRay) -> Result<bool, String> {
    crate::ray_intersects(world, &to_ray_query(ray))
}

/// Evaluates a batch of 3D perception occlusion rays against completed collider poses,
/// fanning out across the persistent worker pool when `rays.len() >= 16` with bit-exact
/// parity to sequential `blocked`.
pub fn perception_blocked_batch(
    world: &EngineWorld,
    rays: &[PerceptionRay],
) -> Result<Vec<bool>, String> {
    let queries: Vec<crate::RayQuery3d> = rays.iter().map(to_ray_query).collect();
    crate::ray_intersects_batch(world, &queries)
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_extension(
        "engine.perception.physics3d@1",
        json!({"version":1,"scope":"completed_colliders","sensors":false,
            "rays":4096,"endpoint_bias":0.0001}),
        PerceptionQuery3d {
            blocked,
            blocked_batch: perception_blocked_batch,
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{COLLIDER, Collider as AuthorCollider, PhysicsPlugin, RIGID_BODY, RigidBody};
    use engine_core::Transform;
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    #[test]
    fn parallel_perception_blocked_batch_matches_sequential_exact() {
        let mut entities = BTreeMap::new();
        for i in 0..32usize {
            let id = format!("c1000000-0000-4000-8000-{i:012}");
            entities.insert(
                id,
                EntityDef {
                    label: "Wall".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [5., 0., i as f32 * 3.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "fixed".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(AuthorCollider {
                                shape: "box".into(),
                                sensor: false,
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-9000-000000000000".into(),
            label: "Perception 3D batch parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let engine = builder.build(scene, 1).unwrap();
        let world = engine.world();

        let rays: Vec<PerceptionRay> = (0..48)
            .map(|i| PerceptionRay {
                origin: [
                    0.,
                    0.,
                    (i % 32) as f32 * 3. + if i % 3 == 0 { 0. } else { 1.4 },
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
}
