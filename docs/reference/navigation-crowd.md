# Deterministic 3D NavMesh Baking and RVO/ORCA Crowd Avoidance

Kiln's `engine_navigation` crate provides two deterministic, `libm`-only building blocks for
multi-level 3D navigation and local crowd simulation:

1. **3D Multi-Level Triangle-Soup NavMesh Baker** (`engine_navigation::navmesh_bake`):
   bakes arbitrary 3D world-space triangle soups into connected convex polygon regions,
   enforcing overhead clearance for multi-story floors and bridges while excluding low-clearance
   alcoves, applying conservative `agent_radius` boundary insetting, bridging sloped ramps and
   vertical `step_height` stairs, running A* + 3D funnel smoothing, and converting cleanly into
   Kiln's [`NavigationMesh`](navigation.md) representation.
2. **Deterministic RVO / ORCA Local Crowd Avoidance** (`engine_navigation::crowd_avoidance`):
   computes smooth, collision-free horizontal velocities for multi-agent crowds using an
   `O(N * k)` uniform XZ spatial hash grid, multi-level vertical floor isolation, and exact 2D
   ORCA half-plane linear programming (`linear_program2` + `linear_program3` infeasible fallback).

## 3D Multi-Level NavMesh Baking (`navmesh_bake`)

### Configuration (`NavMeshBakeConfig`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `agent_radius` | `f32` | `0.35` | Conservative XZ boundary inset applied to non-portal polygon edges (metres). |
| `agent_height` | `f32` | `1.8` | Minimum overhead headroom required above walkable surfaces (metres). |
| `max_slope_deg` | `f32` | `45.0` | Maximum walkable surface slope angle from `+Y` (degrees, `0..=89`). |
| `step_height` | `f32` | `0.45` | Maximum vertical step delta bridged between adjacent edges (metres). |
| `min_region_area` | `f32` | `0.25` | Minimum post-inset 3D polygon area retained in the baked mesh (m²). |

### Baking Pipeline (`bake_navmesh_from_triangles`)

```rust
use engine_navigation::{NavMeshBakeConfig, bake_navmesh_from_triangles};

let config = NavMeshBakeConfig::default();
let baked = bake_navmesh_from_triangles(&triangles, &config)?;
if let Some(path) = baked.find_path(start, goal) {
    // 3D funnel-smoothed waypoints honoring ramp slopes and stair steps
}
let kiln_mesh = baked.to_navigation_mesh_regions()?;
```

1. **Validation & Canonicalization**: rejects empty soups, non-finite coordinates, out-of-bounds
   vertices, and degenerate zero-area triangles; normalizes signed zero (`-0.0 -> +0.0`),
   cyclically canonicalizes each triangle's vertex order (preserving winding), and sorts all
   triangles canonically so baked output is bit-identical across input permutations.
2. **Walkability & Multi-Level Clearance**: keeps upward-wound triangles satisfying
   `normal.y >= libm::cosf(max_slope_rad)` and checks interior vertical rays against all other
   non-vertical triangles in the soup. Surfaces blocked within `(0, agent_height)` (such as a
   1.0 m low-ceiling alcove) are rejected, while stacked multi-story floors, bridges, and
   underpasses separated by `>= agent_height` are preserved.
3. **Coplanar Convex Merging & Boundary Inset**: merges adjacent coplanar triangles into
   strictly convex polygons (up to 16 vertices per region), preserving exact ramp slopes and
   stair tread elevations. Only non-portal boundary edges are clipped inward in XZ by
   `agent_radius` and projected back onto each polygon's exact 3D plane.
4. **Portals & Kiln Integration**: computes inter-region portals across both seamless shared 3D
   edges (flat floors and sloped ramps) and vertical stair steps (`step_delta <= step_height`).
   `BakedNavMesh::to_navigation_mesh_regions()` emits Kiln [`NavigationMesh`](navigation.md)
   regions with canonical deterministic UUIDs, shared-edge `NavigationPortal` entries, and
   bidirectional `NavigationLink` entries (`Jump` / `Drop`) for vertical step transitions so
   `PreparedNavigation::from_mesh` admits the result directly.
5. **Pathfinding (`BakedNavMesh::find_path`)**: runs A* over portal arrival states followed by
   3D string-pulling (Simple Stupid Funnel Algorithm in XZ with exact 3D hinge/step waypoint
   insertion wherever surface plane or elevation changes).

## Deterministic RVO / ORCA Local Crowd Avoidance (`crowd_avoidance`)

### Types & Defaults

- `CrowdAgent`:
  - `id: u64` — stable unique ID used for canonical neighbor ordering and tie-breaking
  - `position: [f32; 3]`, `velocity: [f32; 3]`, `preferred_velocity: [f32; 3]`
  - `radius: f32`, `max_speed: f32`, `height: f32` (default `1.8`)
- `CrowdAvoidanceConfig`:
  - `neighbor_dist: f32` (default `8.0`)
  - `max_neighbors: usize` (default `12`)
  - `time_horizon: f32` (default `2.0`)
  - `layer_tolerance: f32` (default `0.5`)
  - `dt: f32` (default `1.0 / 60.0`)

### Solver Contract (`CrowdAvoidanceSolver::step`)

```rust
use engine_navigation::{CrowdAgent, CrowdAvoidanceConfig, CrowdAvoidanceSolver};

let velocities = CrowdAvoidanceSolver::step(&agents, &CrowdAvoidanceConfig::default())?;
```

- **Uniform XZ Spatial Hash Grid**: partitions agents into cells of width `neighbor_dist`
  sorted canonically by `(cell_x, cell_z, agent.id)` so neighbor lookup inspects only the 3×3
  adjacent cells (`O(N * k)`), sorted deterministically by `(dist_sq, neighbor.id)` and capped
  at `max_neighbors`.
- **Multi-Level Vertical Isolation**: skips any neighbor with
  `|a.position[1] - b.position[1]| > max(a.height, b.height) + layer_tolerance`, ensuring agents
  crossing a bridge never deflect agents walking through an underpass below.
- **Exact 2D ORCA LP**: builds reciprocal half-plane constraints (`0.5 * u` responsibility split)
  for both non-overlapping (velocity obstacle cone / cut-off circle) and overlapping (single-step
  `dt` separation) pairs, then solves with `linear_program2` and the `linear_program3` minimax
  infeasible fallback, clamping output speed to `max_speed`.
- **Determinism**: all transcendental math (`sqrtf`, `cosf`, `sinf`, `acosf`, `floorf`) is
  routed through `libm`, no `HashMap`/`HashSet` iteration is used, and outputs are bit-identical
  across repeated runs and arbitrary permutations of the input `agents` slice.

## Related Documentation

- [3D navigation, traversal and local avoidance](navigation.md)
- [Crowd steering: performance and congestion](navigation-crowds.md)
- [Bounded 3D corridor smoothing](navigation-smoothing.md)
