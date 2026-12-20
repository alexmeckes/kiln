//! Read-only character collision views. Mixed tile maps split into scratch
//! surfaces so one-way rules never disable an entire map or alter solver state.
use super::{CharacterController2d, CharacterMotor2d, TileSupport2d};
use crate::state::PhysicsState;
use rapier2d::{
    parry::{
        partitioning::{Bvh, BvhBuildStrategy},
        query::{ShapeCastOptions, cast_shapes},
    },
    prelude::*,
};
use std::collections::BTreeSet;

struct Surface {
    entity: String,
    /// A tile identity is exposed only for character-only one-way runs.
    cell: Option<[u32; 2]>,
    handle: ColliderHandle,
    aabb: Aabb,
    one_way: bool,
}

pub(super) struct QueryScene {
    bodies: RigidBodySet,
    colliders: ColliderSet,
    bvh: Bvh,
    surfaces: Vec<Surface>,
    has_one_way: bool,
}

pub(super) struct Support {
    pub id: String,
    pub tile: Option<[u32; 2]>,
    pub one_way: bool,
    pub normal: Vector,
    distance: f32,
}

impl QueryScene {
    pub fn new(physics: &PhysicsState, dt: Option<f32>) -> Result<Self, String> {
        let mut bodies = physics.world.bodies.clone();
        let mut colliders = physics.world.colliders.clone();
        let mut surfaces = Vec::new();
        for (id, link) in &physics.links {
            if !link.enabled {
                continue;
            }
            // Explicit carry is the sole source of platform displacement. A
            // scratch kinematic body must not contribute implicit friction too.
            if bodies[link.body].is_kinematic() {
                bodies[link.body].set_body_type(RigidBodyType::Fixed, false);
            }
            if link.platform.is_some()
                && let Some(dt) = dt
            {
                let body = &physics.world.bodies[link.body];
                let end = body.predict_position_using_velocity(dt);
                colliders[link.collider].set_position(end);
            }
            if let Some(tiles) = &link.tiles
                && tiles.has_one_way()
            {
                let original = &physics.world.colliders[link.collider];
                for part in crate::tiles::collision_parts(tiles, &link.world_template)? {
                    // The original map remains in the persistent solver. Only
                    // these fixed, independently filterable parts enter this BVH.
                    let handle = colliders.insert(
                        ColliderBuilder::new(part.shape)
                            .position(*original.position() * part.pose)
                            .sensor(original.is_sensor())
                            .collision_groups(original.collision_groups()),
                    );
                    let aabb = colliders[handle].compute_aabb();
                    surfaces.push(Surface {
                        entity: id.clone(),
                        cell: part.one_way.then_some(part.first_cell),
                        handle,
                        aabb,
                        one_way: part.one_way,
                    });
                }
            } else {
                let aabb = colliders[link.collider].compute_aabb();
                surfaces.push(Surface {
                    entity: id.clone(),
                    cell: None,
                    handle: link.collider,
                    aabb,
                    one_way: link.platform.as_ref().is_some_and(|p| p.one_way),
                });
            }
        }
        // Keep UUID then authored part order. Equal-distance support ties must
        // not depend on hash iteration, backend handles, or the BVH traversal.
        // Parry's <=2 bulk builder assumes dense slots; insertion supports sparse
        // handles left by despawn and the extra scratch tile colliders.
        let bvh = if surfaces.len() <= 2 {
            let mut bvh = Bvh::new();
            for surface in &surfaces {
                bvh.insert(surface.aabb, surface.handle.into_raw_parts().0);
            }
            bvh
        } else {
            Bvh::from_iter(
                BvhBuildStrategy::Binned,
                surfaces
                    .iter()
                    .map(|surface| (surface.handle.into_raw_parts().0 as usize, surface.aabb)),
            )
        };
        let has_one_way = surfaces.iter().any(|surface| surface.one_way);
        Ok(Self {
            bodies,
            colliders,
            bvh,
            surfaces,
            has_one_way,
        })
    }

    pub fn queries<'a>(
        &'a self,
        physics: &'a PhysicsState,
        id: &str,
        predicate: &'a impl Fn(ColliderHandle, &Collider) -> bool,
    ) -> QueryPipeline<'a> {
        let link = &physics.links[id];
        QueryPipeline {
            dispatcher: physics.world.narrow_phase.query_dispatcher(),
            bvh: &self.bvh,
            bodies: &self.bodies,
            colliders: &self.colliders,
            filter: QueryFilter::default()
                .exclude_rigid_body(link.body)
                .exclude_sensors()
                .groups(crate::geometry::groups(&link.collider_config))
                .predicate(predicate),
        }
    }

    pub fn move_character(&mut self, handle: ColliderHandle, destination: Pose) {
        self.colliders[handle].set_position(destination);
        let aabb = self.colliders[handle].compute_aabb();
        self.bvh.insert(aabb, handle.into_raw_parts().0);
        if let Some(surface) = self.surfaces.iter_mut().find(|s| s.handle == handle) {
            surface.aabb = aabb;
        }
    }

    pub fn support(
        &self,
        queries: &QueryPipeline<'_>,
        shape: &dyn Shape,
        pose: &Pose,
        config: &CharacterController2d,
    ) -> Option<Support> {
        let cos = (glam::Quat::from_rotation_z(config.max_slope_angle) * glam::Vec3::Y).y;
        let distance = config.skin_width + 0.05;
        let area = shape.compute_aabb(pose).loosened(distance);
        let mut nearest: Option<Support> = None;
        for surface in &self.surfaces {
            if !area.intersects(&surface.aabb) {
                continue;
            }
            let collider = &self.colliders[surface.handle];
            if !queries.filter.test(&self.bodies, surface.handle, collider) {
                continue;
            }
            let hit = cast_shapes(
                collider.position(),
                Vector::ZERO,
                collider.shape(),
                pose,
                -Vector::Y,
                shape,
                ShapeCastOptions {
                    max_time_of_impact: distance,
                    target_distance: 0.,
                    stop_at_penetration: false,
                    compute_impact_geometry_on_penetration: true,
                },
            )
            .ok()
            .flatten();
            if let Some(hit) = hit {
                let normal = collider.position().rotation * hit.normal1;
                if normal.y >= cos
                    && nearest
                        .as_ref()
                        .is_none_or(|old| hit.time_of_impact < old.distance)
                {
                    nearest = Some(Support {
                        id: surface.entity.clone(),
                        tile: surface.cell,
                        one_way: surface.one_way,
                        normal,
                        distance: hit.time_of_impact,
                    });
                }
            }
        }
        nearest
    }

    pub fn retained_tile_ignore(
        &self,
        ignored: &Option<TileSupport2d>,
        shape: &dyn Shape,
        pose: &Pose,
    ) -> Option<TileSupport2d> {
        let ignored = ignored.as_ref()?;
        let surface = self.surfaces.iter().find(|surface| {
            surface.entity == ignored.entity
                && surface.cell == Some(ignored.cell)
                && surface.one_way
        })?;
        let tile = surface.aabb;
        let character = shape.compute_aabb(pose);
        // A one-way tile supports characters only on its top plane. Once the
        // capsule clears that plane, ordinary bottom/top filtering keeps the
        // remaining cell volume nonblocking. Waiting for the full cell bottom
        // would retain this ignore forever on a closely spaced lower tier.
        (character.maxs.y >= tile.maxs.y
            && character.maxs.x >= tile.mins.x
            && character.mins.x <= tile.maxs.x)
            .then(|| ignored.clone())
    }

    /// Include scratch tile-run handles, which differ from the persistent map collider.
    pub fn exception_handles(&self, physics: &PhysicsState, id: &str) -> BTreeSet<(u32, u32)> {
        if physics.collision_exceptions.is_empty() {
            return BTreeSet::new();
        }
        self.surfaces
            .iter()
            .filter(|s| crate::collision_exceptions::excludes(physics, id, &s.entity))
            .map(|s| s.handle.into_raw_parts())
            .collect()
    }

    pub fn exclusions(
        &self,
        shape: &dyn Shape,
        start: &Pose,
        config: &CharacterController2d,
        motor: &CharacterMotor2d,
    ) -> BTreeSet<(u32, u32)> {
        if !self.has_one_way && motor.blocked_platform.is_none() {
            return BTreeSet::new();
        }
        let mut bottom: Option<f32> = None;
        self.surfaces
            .iter()
            .filter_map(|surface| {
                if motor.blocked_platform.as_ref() == Some(&surface.entity) {
                    return Some(surface.handle.into_raw_parts());
                }
                if !surface.one_way {
                    return None;
                }
                let ignored = match surface.cell {
                    Some(cell) => motor
                        .ignored_tile
                        .as_ref()
                        .is_some_and(|tile| tile.entity == surface.entity && tile.cell == cell),
                    None => motor.ignored_platform.as_ref() == Some(&surface.entity),
                };
                if ignored || motor.vertical_velocity > 0. {
                    return Some(surface.handle.into_raw_parts());
                }
                let bottom = *bottom.get_or_insert_with(|| shape.compute_aabb(start).mins.y);
                let top = surface.aabb.maxs.y;
                (bottom < top - config.skin_width * 0.25).then(|| surface.handle.into_raw_parts())
            })
            .collect()
    }
}
