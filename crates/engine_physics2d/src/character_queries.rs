//! Persistent incremental 2D character collision cache and BVH-backed queries.
//! Mixed tile maps split into scratch surfaces so one-way rules never disable an
//! entire map or alter solver state. Moving platforms are represented by a tiny
//! pose-override list applied in-place instead of cloning `RigidBodySet`/`ColliderSet`.
use super::{CharacterController2d, CharacterMotor2d, TileSupport2d};
use crate::{BodyKind2d, state::PhysicsState};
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

#[derive(Clone, Copy)]
pub(super) struct PlatformPoseOverride2d {
    handle: ColliderHandle,
    surface_idx: u32,
    start_pose: Pose,
    end_pose: Pose,
    start_aabb: Aabb,
    end_aabb: Aabb,
}

/// Non-serialized per-world cache for swept 2D character queries.
///
/// Retains the scratch `RigidBodySet` (with kinematic bodies switched to `Fixed`
/// so explicit carry is the sole platform displacement source), `ColliderSet`
/// (including split one-way tile runs), persistent Parry 2D `Bvh`, O(1) slot-to-surface
/// map, and a dedicated `one_way_surfaces` index so `exclusions()` is O(N_one_way).
/// Invalidated on structural, activation, material, mass, motion-setting, or collision
/// exception edits and cleared on `Clone`/`Deserialize`.
pub(crate) struct CharacterQueryCache2d {
    bodies: RigidBodySet,
    colliders: ColliderSet,
    bvh: Bvh,
    surfaces: Vec<Surface>,
    slot_to_surface: Vec<u32>,
    one_way_surfaces: Vec<u32>,
    mutable_links: Vec<(RigidBodyHandle, ColliderHandle, bool)>,
    platform_links: Vec<(RigidBodyHandle, ColliderHandle, u32)>,
    changed_slots: Vec<u32>,
}

pub(super) struct Support {
    pub id: String,
    pub tile: Option<[u32; 2]>,
    pub one_way: bool,
    pub normal: Vector,
    distance: f32,
}

impl CharacterQueryCache2d {
    pub(super) fn build(physics: &PhysicsState) -> Result<Self, String> {
        let mut bodies = physics.world.bodies.clone();
        let mut colliders = physics.world.colliders.clone();
        let mut surfaces = Vec::with_capacity(physics.links.len());
        let mut slot_to_surface = Vec::new();
        let mut one_way_surfaces = Vec::new();
        let mut mutable_links = Vec::new();
        let mut platform_links = Vec::new();
        let mut static_aabbs = Vec::with_capacity(physics.links.len());
        let mut mutable_aabbs = Vec::new();
        let mut static_min_x = 0.0f32;
        for (id, link) in &physics.links {
            if !link.enabled {
                continue;
            }
            // Explicit carry is the sole source of platform displacement. A
            // scratch kinematic body must not contribute implicit friction too.
            let was_kinematic = bodies[link.body].is_kinematic();
            if was_kinematic {
                bodies[link.body].set_body_type(RigidBodyType::Fixed, false);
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
                    let surf_idx = surfaces.len() as u32;
                    let slot = handle.into_raw_parts().0 as usize;
                    if slot_to_surface.len() <= slot {
                        slot_to_surface.resize(slot + 1, u32::MAX);
                    }
                    slot_to_surface[slot] = surf_idx;
                    if part.one_way {
                        one_way_surfaces.push(surf_idx);
                    }
                    static_min_x = static_min_x.min(aabb.mins.x);
                    static_aabbs.push((slot, aabb));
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
                let surf_idx = surfaces.len() as u32;
                let slot_u32 = link.collider.into_raw_parts().0;
                let slot = slot_u32 as usize;
                if slot_to_surface.len() <= slot {
                    slot_to_surface.resize(slot + 1, u32::MAX);
                }
                slot_to_surface[slot] = surf_idx;
                let one_way = link.platform.as_ref().is_some_and(|p| p.one_way);
                if one_way {
                    one_way_surfaces.push(surf_idx);
                }
                surfaces.push(Surface {
                    entity: id.clone(),
                    cell: None,
                    handle: link.collider,
                    aabb,
                    one_way,
                });
                if link.platform.is_some() {
                    platform_links.push((link.body, link.collider, surf_idx));
                }
                let is_mutable = was_kinematic || link.config.kind != BodyKind2d::Fixed;
                if is_mutable {
                    mutable_links.push((link.body, link.collider, was_kinematic));
                    mutable_aabbs.push((link.character.is_some(), slot_u32, aabb));
                } else {
                    static_min_x = static_min_x.min(aabb.mins.x);
                    static_aabbs.push((slot, aabb));
                }
            }
        }
        // Keep BVH tree topology 100% invariant across warm refits vs cold checkpoint
        // restores, placing mutable leaves strictly below `static_min_x` in ascending
        // priority order (characters < platforms/dynamics < fixed world) so platforms
        // and fixed geometry always take precedence during depenetration.
        mutable_aabbs.sort_by_key(|&(is_char, _, _)| !is_char);
        let total = static_aabbs.len() + mutable_aabbs.len();
        let bvh = if total <= 2 {
            let mut bvh = Bvh::new();
            for (_, slot, aabb) in mutable_aabbs {
                bvh.insert(aabb, slot);
            }
            for (slot, aabb) in static_aabbs {
                bvh.insert(aabb, slot as u32);
            }
            bvh
        } else {
            let base_x = static_min_x - 1000.0 - mutable_aabbs.len() as f32;
            let mut build_aabbs = Vec::with_capacity(total);
            build_aabbs.extend(static_aabbs);
            for (m, &(_, slot, _)) in mutable_aabbs.iter().enumerate() {
                let p = Vector::new(base_x + m as f32, 0.0);
                build_aabbs.push((slot as usize, Aabb::new(p, p)));
            }
            let mut bvh = Bvh::from_iter(BvhBuildStrategy::Binned, build_aabbs);
            if !mutable_aabbs.is_empty() {
                let mut changed = Vec::with_capacity(mutable_aabbs.len());
                for (_, slot, real_aabb) in mutable_aabbs {
                    if bvh
                        .update_partially_if_present(real_aabb, slot, 0.0)
                        .is_some()
                    {
                        changed.push(slot);
                    }
                }
                if !changed.is_empty() {
                    bvh.refit_partial(&[], &changed);
                }
            }
            bvh
        };
        Ok(Self {
            bodies,
            colliders,
            bvh,
            surfaces,
            slot_to_surface,
            one_way_surfaces,
            mutable_links,
            platform_links,
            changed_slots: Vec::new(),
        })
    }

    pub(super) fn sync_from(&mut self, physics: &PhysicsState) {
        self.changed_slots.clear();
        let use_partial = self.bvh.leaf_count() > 2;
        for &(body_h, coll_h, was_kinematic) in &self.mutable_links {
            let live_pos = *physics.world.colliders[coll_h].position();
            if *self.colliders[coll_h].position() != live_pos {
                self.colliders[coll_h].set_position(live_pos);
                let aabb = self.colliders[coll_h].compute_aabb();
                let slot = coll_h.into_raw_parts().0;
                if let Some(&surf_idx) = self.slot_to_surface.get(slot as usize)
                    && surf_idx != u32::MAX
                {
                    self.surfaces[surf_idx as usize].aabb = aabb;
                }
                if use_partial {
                    if self
                        .bvh
                        .update_partially_if_present(aabb, slot, 0.0)
                        .is_some()
                    {
                        self.changed_slots.push(slot);
                    }
                } else if self.bvh.leaf_node(slot).is_some() {
                    self.bvh.insert(aabb, slot);
                }
            }
            if !was_kinematic {
                let live_body = &physics.world.bodies[body_h];
                let cached_body = &self.bodies[body_h];
                if !live_body.is_sleeping()
                    || live_body.body_type() != cached_body.body_type()
                    || live_body.position() != cached_body.position()
                    || live_body.linvel() != cached_body.linvel()
                    || live_body.angvel() != cached_body.angvel()
                {
                    self.bodies[body_h] = live_body.clone();
                }
            }
        }
        if use_partial && !self.changed_slots.is_empty() {
            self.bvh.refit_partial(&[], &self.changed_slots);
        }
    }

    pub(super) fn collect_advancing_platforms(
        &self,
        physics: &PhysicsState,
        dt: f32,
        out: &mut Vec<PlatformPoseOverride2d>,
    ) -> bool {
        out.clear();
        let mut has_moving_platforms = false;
        for &(body_h, coll_h, surf_idx) in &self.platform_links {
            let body = &physics.world.bodies[body_h];
            if body.is_kinematic() && (body.linvel() != Vector::ZERO || body.angvel() != 0.) {
                has_moving_platforms = true;
            }
            let start_pose = *self.colliders[coll_h].position();
            let end_pose = body.predict_position_using_velocity(dt);
            if end_pose != start_pose {
                let start_aabb = self.surfaces[surf_idx as usize].aabb;
                let end_aabb = self.colliders[coll_h].shape().compute_aabb(&end_pose);
                out.push(PlatformPoseOverride2d {
                    handle: coll_h,
                    surface_idx: surf_idx,
                    start_pose,
                    end_pose,
                    start_aabb,
                    end_aabb,
                });
            }
        }
        has_moving_platforms
    }

    pub(super) fn apply_platform_overrides(&mut self, overrides: &[PlatformPoseOverride2d]) {
        if overrides.is_empty() {
            return;
        }
        self.changed_slots.clear();
        let use_partial = self.bvh.leaf_count() > 2;
        for ov in overrides {
            self.colliders[ov.handle].set_position(ov.end_pose);
            self.surfaces[ov.surface_idx as usize].aabb = ov.end_aabb;
            let slot = ov.handle.into_raw_parts().0;
            if use_partial {
                if self
                    .bvh
                    .update_partially_if_present(ov.end_aabb, slot, 0.0)
                    .is_some()
                {
                    self.changed_slots.push(slot);
                }
            } else if self.bvh.leaf_node(slot).is_some() {
                self.bvh.insert(ov.end_aabb, slot);
            }
        }
        if use_partial && !self.changed_slots.is_empty() {
            self.bvh.refit_partial(&[], &self.changed_slots);
        }
    }

    pub(super) fn restore_platform_overrides(&mut self, overrides: &[PlatformPoseOverride2d]) {
        if overrides.is_empty() {
            return;
        }
        self.changed_slots.clear();
        let use_partial = self.bvh.leaf_count() > 2;
        for ov in overrides {
            self.colliders[ov.handle].set_position(ov.start_pose);
            self.surfaces[ov.surface_idx as usize].aabb = ov.start_aabb;
            let slot = ov.handle.into_raw_parts().0;
            if use_partial {
                if self
                    .bvh
                    .update_partially_if_present(ov.start_aabb, slot, 0.0)
                    .is_some()
                {
                    self.changed_slots.push(slot);
                }
            } else if self.bvh.leaf_node(slot).is_some() {
                self.bvh.insert(ov.start_aabb, slot);
            }
        }
        if use_partial && !self.changed_slots.is_empty() {
            self.bvh.refit_partial(&[], &self.changed_slots);
        }
    }

    pub(super) fn queries<'a>(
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

    pub(super) fn move_character(&mut self, handle: ColliderHandle, destination: Pose) {
        self.colliders[handle].set_position(destination);
        let aabb = self.colliders[handle].compute_aabb();
        let slot = handle.into_raw_parts().0;
        if let Some(&surf_idx) = self.slot_to_surface.get(slot as usize)
            && surf_idx != u32::MAX
        {
            self.surfaces[surf_idx as usize].aabb = aabb;
        }
        if self.bvh.leaf_count() > 2 {
            if self
                .bvh
                .update_partially_if_present(aabb, slot, 0.0)
                .is_some()
            {
                self.bvh.refit_partial(&[], &[slot]);
            }
        } else if self.bvh.leaf_node(slot).is_some() {
            self.bvh.insert(aabb, slot);
        }
    }

    /// BVH-backed walkable support query with canonical `surface_idx` tie-breaking
    /// (bit-exact parity with ascending UUID / authored-part linear order).
    pub(super) fn support(
        &self,
        queries: &QueryPipeline<'_>,
        shape: &dyn Shape,
        pose: &Pose,
        config: &CharacterController2d,
    ) -> Option<Support> {
        let cos = (glam::Quat::from_rotation_z(config.max_slope_angle) * glam::Vec3::Y).y;
        let distance = config.skin_width + 0.05;
        let area = shape.compute_aabb(pose).loosened(distance);
        let mut nearest: Option<(u32, Support)> = None;
        for leaf_slot in self.bvh.intersect_aabb(&area) {
            let Some(&surface_idx) = self.slot_to_surface.get(leaf_slot as usize) else {
                continue;
            };
            if surface_idx == u32::MAX {
                continue;
            }
            let surface = &self.surfaces[surface_idx as usize];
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
                    && nearest.as_ref().is_none_or(|(best_idx, old)| {
                        hit.time_of_impact < old.distance
                            || (hit.time_of_impact == old.distance && surface_idx < *best_idx)
                    })
                {
                    nearest = Some((
                        surface_idx,
                        Support {
                            id: surface.entity.clone(),
                            tile: surface.cell,
                            one_way: surface.one_way,
                            normal,
                            distance: hit.time_of_impact,
                        },
                    ));
                }
            }
        }
        nearest.map(|(_, s)| s)
    }

    pub(super) fn retained_tile_ignore(
        &self,
        ignored: &Option<TileSupport2d>,
        shape: &dyn Shape,
        pose: &Pose,
    ) -> Option<TileSupport2d> {
        let ignored = ignored.as_ref()?;
        let surface = self.one_way_surfaces.iter().find_map(|&idx| {
            let surface = &self.surfaces[idx as usize];
            (surface.entity == ignored.entity && surface.cell == Some(ignored.cell))
                .then_some(surface)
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
    pub(super) fn exception_handles(
        &self,
        physics: &PhysicsState,
        id: &str,
    ) -> BTreeSet<(u32, u32)> {
        if physics.collision_exceptions.is_empty() {
            return BTreeSet::new();
        }
        self.surfaces
            .iter()
            .filter(|s| crate::collision_exceptions::excludes(physics, id, &s.entity))
            .map(|s| s.handle.into_raw_parts())
            .collect()
    }

    /// O(N_one_way) exclusion set for one-way surfaces and any blocked platform.
    pub(super) fn exclusions(
        &self,
        physics: &PhysicsState,
        shape: &dyn Shape,
        start: &Pose,
        config: &CharacterController2d,
        motor: &CharacterMotor2d,
    ) -> BTreeSet<(u32, u32)> {
        if self.one_way_surfaces.is_empty() && motor.blocked_platform.is_none() {
            return BTreeSet::new();
        }
        let mut excluded = BTreeSet::new();
        if let Some(blocked) = motor.blocked_platform.as_deref()
            && let Some(link) = physics.links.get(blocked)
            && link.enabled
        {
            excluded.insert(link.collider.into_raw_parts());
        }
        if self.one_way_surfaces.is_empty() {
            return excluded;
        }
        let mut bottom: Option<f32> = None;
        for &surf_idx in &self.one_way_surfaces {
            let surface = &self.surfaces[surf_idx as usize];
            let ignored = match surface.cell {
                Some(cell) => motor
                    .ignored_tile
                    .as_ref()
                    .is_some_and(|tile| tile.entity == surface.entity && tile.cell == cell),
                None => motor.ignored_platform.as_ref() == Some(&surface.entity),
            };
            if ignored || motor.vertical_velocity > 0. {
                excluded.insert(surface.handle.into_raw_parts());
                continue;
            }
            let bottom = *bottom.get_or_insert_with(|| shape.compute_aabb(start).mins.y);
            let top = surface.aabb.maxs.y;
            if bottom < top - config.skin_width * 0.25 {
                excluded.insert(surface.handle.into_raw_parts());
            }
        }
        excluded
    }
}
