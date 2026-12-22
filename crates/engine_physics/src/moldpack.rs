//! Deterministic `mold-runtime` physics bridges:
//! - Convert `MOLDPAK1` VHACD [`PackCollider`] hulls into Kiln Rapier [`CompoundCollider`] /
//!   [`PreparedCollision`] assets.
//! - Query massive static world geometry via [`StaticWorldBvh`] (`TrimeshBvh` raycast,
//!   sphere-cast, continuous capsule sweep, and line-of-sight) without exceeding Rapier's
//!   per-collider triangle budgets.

use crate::{
    CollisionMeshSource, CollisionPreparationKind, CompoundCollider, PreparedCollision,
    prepare_collision,
};
pub use mold_runtime::{
    CapsuleSweepHit, PackCollider, RayHit, SphereCastHit, TrimeshBvh, WorldPhysicsNav,
};

/// Convert `MOLDPAK1` VHACD convex hull [`PackCollider`] records into a cooked Kiln
/// [`CompoundCollider`] validated through Rapier's canonical hull cooker (`1..=16` parts).
pub fn pack_colliders_to_compound(colliders: &[PackCollider]) -> Result<CompoundCollider, String> {
    match pack_colliders_to_prepared(CollisionPreparationKind::Compound, colliders)? {
        PreparedCollision::Compound(compound) => Ok(compound),
        _ => Err("Expected compound collision output".into()),
    }
}

/// Convert `MOLDPAK1` [`PackCollider`] records into any Kiln [`PreparedCollision`] variant
/// (`ConvexHull`, `Compound`, or `TriMesh`).
pub fn pack_colliders_to_prepared(
    kind: CollisionPreparationKind,
    colliders: &[PackCollider],
) -> Result<PreparedCollision, String> {
    if colliders.is_empty() {
        return Err("PackCollider slice must contain at least one collider".into());
    }
    let mut sources = Vec::with_capacity(colliders.len());
    for collider in colliders {
        if !collider.indices.len().is_multiple_of(3) {
            return Err(format!(
                "PackCollider '{}' index count {} is not a multiple of 3",
                collider.name,
                collider.indices.len()
            ));
        }
        let triangles: Vec<[u32; 3]> = collider.indices.as_chunks::<3>().0.to_vec();
        sources.push(CollisionMeshSource {
            vertices: collider.positions.clone(),
            triangles,
        });
    }
    prepare_collision(kind, &sources)
}

/// Read-only static world BVH2 collider adapter backed by `mold_runtime::TrimeshBvh`.
///
/// Uses pure algebraic AABB/triangle queries (zero heap allocations on hot paths, zero host
/// float transcendentals) so camera obstruction, grounding, and LOS checks stay bit-deterministic
/// across native and `wasm32`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StaticWorldBvh {
    bvh: TrimeshBvh,
}

impl StaticWorldBvh {
    /// Wrap an existing [`TrimeshBvh`].
    pub fn from_trimesh(bvh: TrimeshBvh) -> Self {
        Self { bvh }
    }

    /// Extract a named static world BVH from a decoded `MOLDPAK1` [`WorldPhysicsNav`] payload.
    pub fn from_world_physics_nav(world: &WorldPhysicsNav, key: &str) -> Option<Self> {
        world.trimesh_bvhs.get(key).cloned().map(Self::from_trimesh)
    }

    /// Build a [`StaticWorldBvh`] directly from static triangles.
    pub fn build(positions: Vec<[f32; 3]>, indices: Vec<[u32; 3]>) -> Result<Self, String> {
        TrimeshBvh::build(positions, indices)
            .map(Self::from_trimesh)
            .map_err(|e| e.to_string())
    }

    /// Borrow the underlying [`TrimeshBvh`].
    pub fn inner(&self) -> &TrimeshBvh {
        &self.bvh
    }

    /// Number of indexed triangles stored in the BVH.
    pub fn triangle_count(&self) -> usize {
        self.bvh.indices.len()
    }

    /// Zero-allocation closest ray hit along `origin + t * dir` (`0 <= t <= max_t`).
    pub fn raycast(&self, origin: [f32; 3], dir: [f32; 3], max_t: f32) -> Option<RayHit> {
        self.bvh.raycast(origin, dir, max_t)
    }

    /// Zero-allocation swept sphere impact along `delta`.
    pub fn sphere_cast(
        &self,
        center: [f32; 3],
        radius: f32,
        delta: [f32; 3],
    ) -> Option<SphereCastHit> {
        self.bvh.sphere_cast(center, radius, delta)
    }

    /// Zero-allocation continuous swept capsule (`p0..p1`, `radius`) impact along `delta`.
    pub fn sweep_capsule(
        &self,
        p0: [f32; 3],
        p1: [f32; 3],
        radius: f32,
        delta: [f32; 3],
    ) -> Option<CapsuleSweepHit> {
        self.bvh.sweep_capsule(p0, p1, radius, delta)
    }

    /// Returns `true` when the open segment `from -> to` has unobstructed line of sight.
    pub fn has_line_of_sight(&self, from: [f32; 3], to: [f32; 3]) -> bool {
        let delta = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
        let dist_sq = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
        if !dist_sq.is_finite() || dist_sq <= 1e-12 {
            return true;
        }
        let dist = dist_sq.sqrt();
        let inv = 1.0 / dist;
        let dir = [delta[0] * inv, delta[1] * inv, delta[2] * inv];
        self.bvh.raycast(from, dir, dist).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_collider(name: &str, min: [f32; 3], max: [f32; 3]) -> PackCollider {
        let positions = vec![
            [min[0], min[1], min[2]],
            [max[0], min[1], min[2]],
            [max[0], max[1], min[2]],
            [min[0], max[1], min[2]],
            [min[0], min[1], max[2]],
            [max[0], min[1], max[2]],
            [max[0], max[1], max[2]],
            [min[0], max[1], max[2]],
        ];
        let indices = vec![
            0, 2, 1, 0, 3, 2, // -Z
            4, 5, 6, 4, 6, 7, // +Z
            0, 1, 5, 0, 5, 4, // -Y
            2, 3, 7, 2, 7, 6, // +Y
            0, 4, 7, 0, 7, 3, // -X
            1, 2, 6, 1, 6, 5, // +X
        ];
        PackCollider {
            name: name.into(),
            kind: "convex_hull".into(),
            positions,
            normals: Vec::new(),
            indices,
            bounds: (min, max),
        }
    }

    #[test]
    fn vhacd_pack_colliders_cook_into_kiln_compound_collider() {
        let pillars = vec![
            box_collider("left_pillar", [-2.0, 0.0, -0.5], [-1.0, 3.0, 0.5]),
            box_collider("right_pillar", [1.0, 0.0, -0.5], [2.0, 3.0, 0.5]),
        ];
        let compound = pack_colliders_to_compound(&pillars).unwrap();
        assert_eq!(compound.parts.len(), 2);
    }

    #[test]
    fn static_world_bvh_raycast_capsule_sweep_and_los() {
        // Vertical wall quad at x = 5.0 covering y in [-5, 5], z in [0, 5]
        let bvh = StaticWorldBvh::build(
            vec![
                [5.0, -5.0, 0.0],
                [5.0, 5.0, 0.0],
                [5.0, 5.0, 5.0],
                [5.0, -5.0, 5.0],
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        )
        .unwrap();
        assert_eq!(bvh.triangle_count(), 2);
        let hit = bvh.raycast([0.0, 0.0, 1.5], [1.0, 0.0, 0.0], 10.0).unwrap();
        assert!((hit.t - 5.0).abs() < 1e-4);
        assert!(!bvh.has_line_of_sight([0.0, 0.0, 1.5], [10.0, 0.0, 1.5]));
        assert!(bvh.has_line_of_sight([0.0, 0.0, 1.5], [4.0, 0.0, 1.5]));

        let sweep = bvh
            .sweep_capsule([1.0, 0.0, 0.5], [1.0, 0.0, 1.5], 0.5, [6.0, 0.0, 0.0])
            .unwrap();
        assert!(sweep.t > 0.5 && sweep.t < 0.7);
    }
}
