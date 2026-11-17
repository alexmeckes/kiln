# World-XY grid navigation

Navigation2D routes continuous world-XY points through an explicitly authored
weighted grid. It is separate from platformer movement and the 3D navigation mesh.
Route queries never move entities. A physical follower uses these routes as intent
and retains collision authority in the top-down circle motor.

## Authored grid and world frame

Install `FeaturesTypesPlugin` or `FeaturesPlugin`. Put both `engine.grid_map@1` and
`engine.navigation_grid2d@1` on the grid entity:

```json
{
  "engine.grid_map@1": {
    "width": 3,
    "height": 3,
    "costs": [1, 1, 1, 1, 0, 1, 1, 1, 1]
  },
  "engine.navigation_grid2d@1": {
    "origin": [-3, 7],
    "cell_size": [1, 1]
  }
}
```

The origin is the **minimum world XY corner**. Columns increase +X and rows
increase +Y. This deliberately differs from LevelMap's top-left origin and -Y
rows. Grid owner transforms and parents do not move or rescale the navigation
frame. Costs are row-major; zero blocks travel, while entering a positive cell
pays its integer weight. No collider, level map, sprite, or GridOccupant is
implicitly converted to an obstacle. Supply `excluded_cells` explicitly.

Each grid axis has 1–256 cells, with at most 16,384 cells in a grid. There are at
most 16 Navigation2D grids and 16,384 associated cells in a complete scene. Cell
sizes are finite `0.01..1000` metres per axis; origins and the complete frame stay
within ±100,000 metres. Every emitted f32 cell center must remain strictly inside
its logical cell after rounding. Frames that cannot represent their centers fail
admission instead of moving a route into a neighboring cell.

## Conservative clearance

`NavigationProfile2d` declares `radius: 0.001..1000` and
`skin_width: 0..0.2`, in world metres. The route envelope is a square with
half-extent `radius + skin_width`. Any **touch**, including zero-area contact with
a blocked cell or the outer frame boundary, rejects clearance. Exact-fit circular
corridors can therefore reject. There is no hidden geometric epsilon.

Preparation builds a blocked-cell summed-area table and tests every actual rounded
cell center. A segment uses its axis-aligned bounding rectangle expanded by the
same envelope. This is conservative for diagonal endpoint links, and it can reject
a link whose circular sweep would fit. All geometry arithmetic uses f64 derived
from validated f32 inputs; returned waypoints remain the actual f32 points checked.

`prepare_navigation_grid2d(map, frame, profile, excluded_cells)` returns
`PreparedNavigation2d`. Its fields are private, and it cannot be deserialized from
untrusted input or a save. Reuse it only for exactly matching source and policy:

- `source_hash()` covers all GridMap dimensions/weights and the explicit frame.
- `preparation_hash()` also covers profile and canonical sorted exclusions.
- `inspect()` returns bounds, counts, effective envelope and row-major eligible
  centers, bounded by the authored cell capacity.
- `segment_clear(start, end)` checks a conservative segment without allocating a
  path or changing state. Bounded outside-grid points return false; nonfinite or
  out-of-world-range values return an error.

Preparation is bounded by grid size. Each clearance observation uses constant-time
prefix counts, including bounded edge corrections for floating-point division.
The physics follower owns its bounded derived cache; prepared tables do not enter
checkpoints and are rebuilt from source and policy on restoration.

## Weighted routes and exact endpoints

`route_navigation2d(map, frame, query)` is the convenience API. Repeated queries
with an unchanged preparation can call `prepared.route(start, goal, max_cost)`.

```json
{
  "start": [-2.5, 7.5],
  "goal": [-0.5, 9.5],
  "profile": { "radius": 0.2, "skin_width": 0.02 },
  "excluded_cells": [],
  "max_cost": 100
}
```

The kernel checks the exact start footprint, its link to the containing cell
center, the exact goal footprint, and its link from the goal cell center. It never
snaps an endpoint or searches a neighboring cell to conceal an invalid point.
Distinct endpoints in one cell still travel through the center with both links
checked. Identical clear endpoints return a one-point, zero-cost route; an actor
already at its goal is never sent to the center and back.

The existing deterministic GridMap Dijkstra search finds a minimum-weight
four-neighbor route among eligible centers. Row-major cell index breaks equal
cost ties. Cost is the sum of entered cell weights; the start cell and exact
endpoint links cost zero. This is a weighted center graph, not a continuous
shortest-distance path. `max_cost` is `0..16,384,000`.

A result includes the original query, both hashes, a typed status, a concise reason
and an optional route. Statuses are:

- `found`: at most 512 path cells and 514 waypoints. Cells include both endpoints;
  waypoints include exact start, traversed centers and exact goal, with adjacent
  identical points removed.
- `start_blocked` or `goal_blocked`: an endpoint is outside this frame, its
  footprint is blocked, or its complete center link is blocked.
- `unreachable`: no center path satisfies the declared cost budget.
- `route_limit`: the selected minimum-weight path exceeds 512 cells. No partial
  path is reported as success, and no higher-cost shorter path is substituted.

Malformed source, invalid numbers, nonexistent exclusion cells and invalid bounds
return errors before search. Queries contain no live callbacks, simulation ticks
or game startup. A `found` route establishes only clearance against the declared
grid; physical obstruction can still prevent arrival.

## Verification

The kernel tests cover weighted ties, costs, +Y rows, independent world frames,
explicit blockers, exact-fit rejection, same-cell links, identical endpoints,
route capacity and source/policy identities. An independent rectangle-scan oracle
checks prefix observations at boundaries, decimal cell sizes and distant origins.
Scene admission checks joint source/frame bounds and complete-grid capacity.

```sh
cargo test -p engine_features --test it --locked -- navigation2d:: grid::
node crates/engine_features/examples/verify_navigation2d.mjs
```

The conformance helper compares full native/Wasm source, eligible cells, routes,
statuses, schemas, hashes, catalogs, snapshots, checkpoints and continuation. It
also verifies observation immutability and zero-delta scene reconciliation. These
pure checks do not establish physical follower arrival or browser rendering.
