# 3D navigation, traversal and local avoidance

Navigation separates **declared walkable space**, deterministic route queries and
physical movement. `engine.navigation_mesh@1` contains convex floor regions and
shared-boundary portals. Queries return world-space foot points; they never move
an entity. Physics remains collision authority when a game follows the route.

Install `FeaturesTypesPlugin` or `FeaturesPlugin` to register the mesh. Its region
and portal IDs are canonical UUIDs scoped to that mesh, distinct from the scene
entity containing it. Coordinates are **static world coordinates**: transforming
or reparenting the containing entity does not move its navigation geometry.

## Choose a navigation layer

Start with the lowest layer that answers the task. These are 3D world-foot
contracts; use [world-XY routing](navigation2d.md) or
[platformer navigation](platformer-navigation2d.md) for their separate 2D solvers.

| Need | Contract / API | Ownership and limits |
| --- | --- | --- |
| Ask whether a route exists | `PreparedNavigation` [route queries](#projection-and-routes) | Read-only geometry query; does not execute movement or prove physical arrival. |
| Walk to a point | `PhysicsNavigationPlugin`, `move_navigation_to` / `cancel_navigation` | Requires Features and Physics plugins; submits intent to the capsule controller. |
| Follow an entity | [`PhysicsNavigationTargetsPlugin`](navigation-targets.md), `follow_navigation_target` | Captures lifetimes; bounded point updates, world offsets and stop/resume hysteresis. No automatic target selection. |
| Bound individual searches | [`PhysicsNavigationBudgetedPlugin`](navigation-budgeted.md) | Requires runtime jobs; preserves pending search state and shared operation quotas. |
| Share searches for an exact destination | [`PhysicsNavigationSharedPlugin`](navigation-shared.md) | Alternative to individual budgeted planning; compatible exact goals share bounded fields. |
| Shorten the accepted walking corridor | [`NavigationPathSmoothing`](navigation-smoothing.md) on the agent | Keeps corridor/physical gates and bounded lookahead; does not change route topology. |
| Reduce local crowd collisions | [`NavigationAvoidance`](navigation-crowds.md) on the agent | Bounded local steering; it does not guarantee that a crowded doorway drains. |
| Reserve a narrow passage explicitly | [`PhysicsNavigationPassagesPlugin`](navigation-passages.md) and manual request/cancel/retry/take | Requires ownership scopes and reservations; physical clearance controls release. |
| Include passages in ordinary route following | [`NavigationPassageRoute`](navigation-route-passages.md) on the passage | Stable two-portal X/Z walking interiors; normal move/cancel owns admission and acknowledgement. |

Install only the chosen opt-in layers in the selected game factory. Registering a
component type does not execute its system. Use [discovery](../guides/discovery.md) to check
that factory, then the [code map](../history/code-map.md#3d-movement-characters-and-animation)
for implementation owners and focused checks.

### Observe the request you issued

`inspect_navigation_request` reports the logical **point** goal/revision even when
an automatic passage uses internal staging points. Raw `NavigationAgentState`
describes the physical follower and may be arrived at a waiting slot while the
logical trip is still following.

`inspect_navigation_target` reports the separate **entity-target** request and its
following/holding/lost/cancelled/waiting phase. Point revisions may change while
that target request stays the same. A holding target follower has cancelled point
intent; `navigation.arrived` is not a substitute for its target phase.

Game policy normally runs before `navigation.follow`; passage users run before
`navigation.passage_routes.prepare`, and target users before
`navigation.targets.prepare`. Existing point move/cancel controls release target
mode. Cancellation inside an owned passage clears physically before stopping.
Restore validates the saved decision; it does not reselect targets or reissue work.

## Surface and clearance contract

A `NavigationRegion` contains `vertices` and `clearance: {radius,height}`. Vertices
are an upward-wound, strictly convex, coplanar polygon of 3–16 floor points. The
region describes permitted **capsule-center positions**, already inset from
unsupported floor edges and obstacles. Clearance is the explicitly declared
maximum capsule radius and total height throughout that region. It is not inferred
from imported meshes, render bounds or arbitrary physical colliders.

A `NavigationPortal` contains `from`, `to`, two `endpoints`, and optional
`bidirectional` (default true). Both endpoints must lie on one boundary edge of
each incident region. The incident regions must be on opposite sides of that edge
in XZ. This admits adjoining slopes and partial shared edges, with continuous walking only. Directed `links` separately connect disconnected
surfaces by explicit jumps and drops. Explicit carrier bindings support elevators and ferries; teleport links remain unsupported.

Geometry admission uses a `0.0001` metre distance tolerance. Every walking segment
lies within one declared convex region under that tolerance; explicit jump/drop
segments identified by `route.traversals` may leave those regions. This is not a
physical collision margin. Authored clearance claims can still be wrong; the
physics consumer must not bypass collision checks because a path was found.

Bounds are 512 regions, 1,024 portals, 256 directed links and 16 vertices per region. Coordinates are
finite within ±100,000 metres. Declared radius is `0.001..1000`; total height is
`2*radius..2000`. Source hashes use canonical semantic JSON, including signed-zero
normalization. A `NavigationBake` contains the exact source hash and derived
normals/slopes. Queries validate serialized derived data before using it;
`validate_navigation_bake(source,bake)` additionally ties it to the expected source.

`validate_navigation_mesh(&mesh)` checks source geometry, portals and links.
Use `bake_navigation(&mesh)` when the caller also needs the derived regions,
source hash and query data. Both paths share the same ordered geometry checks.
In a local release benchmark, 1,024 validation calls across Signal Run’s four
authored meshes took 8.3 ms after separating validation from bake construction.
The previous implementation took 60.5–60.9 ms. Complete mission tick timings
overlapped on the same machine.

## Generated preparation

`NavigationSurfaceRecipe` accepts raw rectangular planar floor patches and
explicit world-space AABB blockers. A patch has XZ `min`/`max` and three elevation
coefficients:

`y = elevation[0] + elevation[1]*(x-min[0]) + elevation[2]*(z-min[1])`

`prepare_navigation` partitions these bounded patches, conservatively accounts for
the requested capsule envelope, merges admitted cells into convex regions and
connects matching shared boundaries. The returned mesh uses the same independently
validated region/portal contract as hand-authored center-safe surfaces. The
coordinate partition is a preparation technique; runtime paths operate on the
resulting surface graph.

Preparation allows 1–32 source surfaces, at most 128 blockers, 256 coordinate
cuts per axis and 65,536 total partition cells across the recipe. The final
512-region/1,024-portal limits still apply. Its requested radius is
`0.001..100`, total height is `2*radius..1000`, and maximum slope is below 89
degrees. Coplanar overlapping floor patches and overlapping planes that cross
at the same height are rejected; stacked floors require explicit headroom blockers.

Only the declared recipe is checked. Supply collision envelopes for walls,
overhangs and ceilings explicitly; a floor patch is not implicitly an overhead
solid. The separate bounded triangle-floor preparation below handles indexed floor meshes;
this is not Recast baking or automatic synchronization with arbitrary game collision data. Reprepare and guardedly replace the component
when the recipe changes.

## Projection and routes

`NavigationQueryProfile` declares radius, total height and maximum slope in
**degrees**, `0..89`. Regions incompatible with the profile are excluded. Requests
can additionally name existing `excluded_regions` explicitly.

`project_navigation` returns the nearest eligible surface point, its region ID and
distance. Equal-distance ties use region UUID order. An explicit maximum projection
distance prevents an off-mesh destination from silently becoming a far-away goal.
The report distinguishes `projected`, `no_eligible_region` and
`outside_projection_limit`; rejected distance remains observable.

`route_navigation` projects both endpoints, then runs deterministic Dijkstra over
arrival-portal/region states. Each crossing uses the portal midpoint. Edge cost is
the world distance between consecutive crossing points. Sorted stable IDs resolve
equal costs, and no hash iteration order influences the result. This is the minimum
route **within the portal-midpoint graph**, not a globally shortest continuous
geodesic through arbitrary portal positions.

A request must supply `max_visited` between 1 and 2,561. Budget exhaustion returns
`budget_exceeded`, even if an unproven candidate has been encountered. It does not
return a partial path as a successful answer. Other outcomes are `found`,
`start_not_found`, `goal_not_found` and `disconnected`.

The returned `NavigationRoute` records the original request, source hash, status,
reason, both projection reports, distance and visited count. A successful route
contains projected start, portal midpoints and projected goal in `waypoints`.
`regions` names the walking corridor; `portals` names each shared-boundary
crossing and `traversals` identifies explicit jump/drop segments. Failed routes
contain no waypoints.

Opt-in [corridor smoothing](navigation-smoothing.md) derives shorter physical
crossing points without changing this search report, cost or chosen corridor.

## Agent operations

The same read-only operation is available as:

```sh
engine navigation --project ROOT --request REQUEST.json
```

MCP uses `engine_navigation` with `{request: ...}`; HTTP uses
`POST /api/navigation` with the request directly. Discover `navigation_schema`
through `engine schema` or the MCP tool schema. Every action requires an existing
project-relative `scene`. Inspect and route also require the mesh entity UUID:

```json
{
  "action": "route",
  "scene": "scenes/main.scene.json",
  "mesh": "90000000-0000-4000-8000-000000000001",
  "query": {
    "start": [1, 0, 1],
    "goal": [9, 0, 9],
    "profile": { "radius": 0.4, "height": 1.8, "max_slope_degrees": 45 },
    "max_projection_distance": 0.2,
    "max_visited": 2561,
    "excluded_regions": []
  }
}
```

`action: "inspect"` returns the mesh and validated bake. `action: "prepare"`
accepts `recipe` and returns `candidate_component`, `bake` and preparation counters.
All responses include the original `document_id`, `document_revision`,
`scene_revision` and `validation_catalog`. Persist the candidate with the observed
original guards using `engine apply` or `engine transact`; preparation itself does
not edit a scene or create an authoring receipt.

These operations dispatch to an already current compiled project before acquiring
observation locks. They never compile, select a publication, recover a pending
transaction or execute startup/stepping systems. Pending recovery and stale builds
are explicit failures. Queries describe pinned authored navigation, not a live
physical collision test. A `found` route is distinct from successful gameplay
arrival; inspect the follower/physics receipts for actual motion and blocking.

## Code and verification

- [Authored and query types](../../crates/engine_features/src/navigation.rs)
- [Geometry admission](../../crates/engine_features/src/navigation_geometry.rs)
- [Projection and deterministic search](../../crates/engine_features/src/navigation_query.rs)
- [Surface preparation](../../crates/engine_features/src/navigation_prepare.rs)
- [Transport-independent Project operation](../../crates/engine_cli/src/navigation.rs)

```sh
cargo test -p engine_features --test it --locked -- navigation::
cargo test -p engine_cli --test it --locked -- navigation::
node crates/engine_features/examples/verify_navigation.mjs
```

Tests cover convex corridor containment around uncovered space, slopes, projection
limits, directional portals, stable ties, clearance filters, disconnected regions,
budget failures and tampered derived data. The conformance helper compares complete
native/Wasm generated geometry, IDs/hashes, all query outcomes, catalog, snapshots
and checkpoint continuation. CLI tests compare complete transport results and
verify that stale-build/pending-recovery observation does not build or publish.

## Capsule followers

Install `PhysicsNavigationPlugin` after `PhysicsPlugin` and `FeaturesPlugin`.
`PhysicsTypesPlugin` registers its serializable types for independent spawn
registries. Put `engine.navigation_agent@1` on a capsule with a character controller,
motor and `engine.character_motion@1`. It references the mesh entity and accepts a
world-foot `destination`, or `null` to idle. The composed capsule dimensions plus
physics skin determine the query profile: radius is half X scale plus skin width,
and height is Y scale plus twice skin width. Positive uniform nonphysical parents
use the existing physical hierarchy rules. Mesh geometry itself remains world-space.

Game policy sets destinations before `navigation.follow`; the follower submits one
planar displacement before `physics.step`. `navigation.complete` copies the actual
physics receipt afterward. The follower never writes transforms or the motor's
velocity mode. Walking leaves jump control alone; explicit traversal launches
write `CharacterMotor.jump`. Character root motion and navigation cannot own the same
capsule. A game can use animation visually while navigation owns physical travel.

The agent's `speed` is bounded by its controller, `arrival_radius` applies only at
the final projected goal, and `projection_distance` bounds endpoint projection.
Intermediate portal points use a tight 0.001 metre planar gate so a large arrival
radius cannot shortcut corners. Vertical arrival tolerance is the controller's
ground-snap distance plus skin width plus 0.05 metres. Gravity and swept capsule
collision handle elevation; navigation supplies no teleport or upward impulse.

Moving destinations replan at `replan_interval` ticks, including small changes.
Changing the mesh/profile, arrival/retry bounds, or explicit `excluded_regions`
replans immediately. Moving an arrived capsule out of its goal gate also replans.
Clearance or slope rejection and disconnected routes become `unreachable` with the
original query and diagnostic retained. An obstacle introduced only in physics does
not secretly alter the declared mesh. Consecutive sweeps with less than 10% progress
along requested travel increment `blocked_ticks`; a stationary capsule at the wrong
elevation also counts after it fails to settle. After the configured threshold and
planning interval, the follower retries from its current foot point. At
`max_replans` exhausted retries it becomes `blocked` and stops requesting travel.
Changing the destination or explicit region closures requests a new plan. There is
no accumulated displacement to release when a blocker disappears.

`engine.navigation_agent_state@1` exposes `idle`, `disabled`, `following`, `arrived`,
`unreachable` or `blocked`, the reason, complete planned route, next waypoint,
planning tick, blockage counters and requested/applied physics receipt. The current
policy destination can differ from the planned destination until the next planning
interval. There are at most 128 followers. Derived mesh/route caches are omitted from
saves and rebuilt from validated sources. Restore recomputes the route, validates
cursor/status relationships, reconstructs submitted displacement and compares the
last receipt exactly. Historical counters demonstrate internal consistency, not
proof of an authentic play history.

## Human and browser inspection

Studio's **Routes** toggle is off by default. The overlay reads bounded
Rust navigation observations and projects points through the renderer's current
camera. It displays planned routes, projected goals, failure status and waypoint
progress. The observation distinguishes pending requested goals from planned goals. Debug lines
can appear through occluders; they are not gameplay geometry or a visibility test.
The overlay caps displayed followers/points and reports truncation. It cannot set a
destination, run pathfinding, advance simulation or mutate checkpoints.

`examples/action-game/scenes/navigation.scene.json` is a standalone Signal Run
course outside the three-scene campaign graph. Keys **1**, **2**, **3** request a wall
detour, a disconnected island and return home; **B** toggles a physical-only corridor
barrier. Migrated campaign sentinels use game-owned patrol/pursuit/return decisions
and the same engine follower. Campaign jump gaps remain disconnected unless explicitly authored with links.

The original static milestone evidence above does not cover the extensions below.
Moving-platform traversal, dynamic mesh carving, 2D surface following and continuous
funnel optimization remain outside the contract. Bounded grid navigation remains
a separate API.


## Directed traversal links

`NavigationMesh.links` is an optional UUID map. Each `NavigationLink` has distinct
`from`/`to` region IDs, floor `entry`/`exit` points on those regions, `kind` (`jump`
or `drop`), capsule `clearance`, `enabled`, and nonnegative `extra_cost`. Links
are directed; author a second link for reverse travel. Drop exits must be lower.
Link length is at most 1000 meters. Physical clearance along a flight remains an
explicit author claim and is checked by actual capsule sweeps during execution.

Route requests opt in using `traversal: {speed,jump_speed,gravity,max_drop}` and
optional `excluded_links`. Walking-only requests never use links. Ballistic
capability checks reject insufficient launch speed, horizontal reach or drop
allowance. Search remains deterministic over portal/link arrival states. Link
cost is approach distance plus anchor distance plus `extra_cost`; the result's
`distance` is that graph cost. `route.traversals` maps segment-start waypoint
indices to link UUIDs; these are the only route segments outside a walkable region.
An explicit query budget of 1–2561 covers the expanded graph. Serialized bakes and
saved routes revalidate complete source links and capabilities.

Capsule followers opt in with `NavigationAgent.traversal = true` and `max_drop`.
Capabilities derive from the registered controller and agent speed. The follower
approaches the entry, requests one grounded jump when needed, and submits only
planar `CharacterMotion` during flight. Existing physics owns gravity, contact,
ceiling response and transforms. `NavigationAgentState.traversal` exposes link,
start tick, timeout and airborne observation. Landing must match the declared exit;
incorrect landing or timeout produces a blocked diagnostic. Changing destination
or link availability requests a new route. Midair checkpoints preserve complete
phase, sampled launch intent and solver continuation; loading never teleports.

## Mesh-derived preparation

`prepare_triangle_navigation` accepts `NavigationTriangleRecipe`: up to 4096
world-space `vertices`, 512 indexed `triangles`, a capsule/slope `profile`, and at
most 128 explicit AABB `blockers`. Only upward floor triangles within the slope
limit become regions. Outer floor edges shrink by the capsule radius; shared
interior edges retain connectivity through overlap portals. Blockers expand by
capsule radius/height and conservatively remove intersecting regions. They do not
recarve triangles, so large triangles around a small obstacle may need subdivision.
Bounds, degenerate triangles, ambiguous connectivity and final region/portal limits
fail explicitly. This is a bounded floor-mesh baker, not a full volumetric or Recast
navigation bake; declare ceilings and other physical obstructions as blockers.

The public operation adds `action: "prepare_triangles"` with that recipe, and
`action: "prepare_asset"` with `asset_id`, explicit source `primitives` (`node`,
`primitive`), a `world_transform` (identity by default), `profile`, and `blockers`.
Asset preparation shares collision-source selection and bounded GLB decoding:
only active, static, unskinned and unmorphed primitives are eligible. Source node
matrices bake first; `world_transform` maps those asset coordinates into navigation
world coordinates. The stricter 512-triangle navigation budget applies afterward.
All variants return original destination guards and a candidate component without
startup or persistence. Apply with those guards through ordinary public operations.

## Dynamic obstacles and crowd steering

`engine.navigation_obstacle@1` on a transformed entity names `mesh`, local
`half_extents` and `enabled`. At most 128 explicit obstacles exist in a world.
The follower samples their transformed world AABBs before movement and closes
intersecting navigation regions for its capsule profile. Authored region closures
are unioned with this derived set; changes trigger replanning without editing the
mesh. This default mode conservatively closes whole regions. Opt-in carving is described below. Physical
colliders alone do not silently become navigation obstacles.

Optional `NavigationAgent.avoidance` supplies `neighbor_distance` (0.1–100 meters),
`horizon_seconds` (0.05–5), and `margin` (0–2 meters). The engine captures all agent
positions, capsule envelopes and previous physical velocities before iterating any
agent. Fixed candidate velocities minimize departure from preferred motion and
predicted capsule conflict. Candidate endpoints must remain in the current convex
walking corridor. The choice, neighbor samples and corridor are inspectable and
checkpointed; exact restoration recomputes submitted motion. Avoidance is disabled
while traversing. Physics remains final collision authority. This bounded local
sampler is not ORCA, does not guarantee deadlock-free dense crowds, and supports
the existing maximum of 128 agents. See [crowd measurements](navigation-crowds.md)
for the 32–128 actor congestion fixture, exact replay checks and scoring bounds.

Scene-layer reconciliation initializes newly admitted follower state without
planning, consuming input, rerunning startup or advancing physics. Its admission
tick distinguishes a pending new follower from incomplete saved history.

Additional verification:

```sh
cargo test -p engine_features --test it --locked -- navigation_mesh_prepare::
cargo test -p engine_physics --test it --locked -- navigation_advanced::
cargo test -p engine_cli --test it --locked -- collider:: navigation::
node crates/engine_physics/examples/verify_navigation_advanced.mjs
```

These engine fixtures cover physical jumps and drops, head-on avoidance,
dynamic obstacle closure and reopening, rejected capabilities, source-frame asset
preparation and exact midair and crowd checkpoint continuation. The carrier
regression checks that changing a jump into a ride without physical bindings
fails both live and authored validation. That check covers the built-in mesh
and a custom component with the same serialized representation. These tests
leave general crowd throughput and arbitrary mesh bake quality unmeasured.

## Runtime carving

Set `engine.navigation_obstacle@1.carve: true` to subtract its sampled world
AABB from the original walkable polygons. Omitted/false preserves whole-region
closure. Subtraction expands XZ bounds by the actual capsule radius plus skin;
vertical overlap uses capsule height and conservative floor extrema on slopes.
It retains convex fragments and reconnects their shared boundaries. Connections
between different authored regions remain restricted to the original portal
intervals and direction. Blocked link endpoints disappear from the derived mesh.
Original region exclusions map to all surviving descendants; link exclusions
still name original links. Fully covered meshes report no eligible start.

The authored mesh remains immutable. Up to128 boxes,512 resulting regions and1024
portals are admitted atomically. Capacity or unsupported fragment geometry is an
error, not a partial carve. Derived envelopes only certify the profile used to
carve them; this is an AABB subtraction, not arbitrary dynamic collider baking.
`carve_navigation` exposes the same pure operation and descendant/link report.
Private per-agent caches are bounded by the 128-agent limit and absent from saves.
Checkpoints retain sampled obstacle bounds and mode; restore reconstructs the
same geometry even when a live obstacle enable/transform edit is pending.

## Physical3D carriers

A `ride` link uses the existing static entry/exit anchors and declared clearance.
On the mesh owner, add `engine.navigation_carriers@1`:

```json
{
  "entities": ["CARRIER_UUID", "ENTRY_SUPPORT_UUID", "EXIT_SUPPORT_UUID"],
  "links": {"LINK_UUID": {"carrier": 0, "entry_support": 1, "exit_support": 2}}
}
```

These are explicit entity bindings; prefab/world remapping preserves their
indices. All three bodies require `engine.character_platform@1: {}`. Stations
are fixed, unrotated solid boxes. Carriers are fixed/kinematic boxes with velocity intent within +/-10m/s per axis;
128 marked bodies maximum. Optional bounded world-Y yaw, swept anchor carry and
aligned docking are described in [navigation expansion](navigation-expansion.md).
Marked kinematics use velocity-driven Rapier bodies and advance from
`RigidBody.velocity` once per fixed tick. Zero-delta velocity edits retain their
new intent without moving the body; complete checkpoints bind this authority. Transform edits are teleports. Legacy unmarked kinematics retain
their existing pose-driven contract. Game policy supplies travel paths and dock
dwell time; navigation does not move the carrier.

Ride phases wait, board to the carrier center, confirm support, ride, and leave
at a level adjacent destination dock. The complete traversal has a30-second
budget. The character controller sweeps carry independently, suppresses duplicate
Rapier friction carry, and reports `support`, `requested_carry`, `applied_carry`,
`carry_blocked` and `blocked_platform`. An obstructed carrier is ignored by that
rider until separation; this prevents subsequent depenetration through a ceiling.
This is bounded character support, including opt-in yaw; it is not a crushing-body
or arbitrary-axis attachment solver. Navigation submits only planar intent. Lost support, obstruction and
expired docking budgets produce a blocked result. Midride saves retain phase,
sampled frames, decision and physical receipts; restore replays the reducer.

`node scripts/check-navigation-expansion.mjs NEW_OUTPUT` exercises carving with a
pending edit, generated2D platformer execution,3D lifts/ferries, blocked carry and
exact native/Wasm saved continuation. See the scripts guide for cache discipline.

## Repeated Rust queries

`PreparedNavigation::from_mesh(&mesh)` bakes and validates once;
`PreparedNavigation::from_bake(bake)` validates an externally supplied bake before
admitting it. Its `route`, `project` and `carve` methods reuse immutable geometry
while validating every request. Carving still validates the complete generated
geometry and returns the same descendant/link report. `bake()` exposes only an
immutable reference. Construct a
new preparation when the source changes, and reconstruct it from saved sources
after restore. This is a derived cache, not new save authority. The ordinary
`route_navigation`/`project_navigation`/`carve_navigation` entry points continue validating untrusted
bakes on every call. Physical followers share admitted geometry with `Arc` across
unchanged sources and uncarved agents, and query the prepared form when replanning.
Source equality, sampled obstacles, profiles and exclusions guard that reuse.
Caches are omitted from saves; restoration reconstructs geometry and validates
routes against the saved samples before continuation.

### Indexed route searches

Prepared navigation also retains a derived adjacency index. Each expansion reads
only that region's outgoing portals and links. Search costs, settlement flags and
predecessors use dense state indices; a bounded ordered frontier replaces the
scan over every discovered state. Decreasing a cost removes the old frontier
entry rather than accumulating stale queue entries.

Indices follow the original `(region UUID, optional arrival UUID)` ordering.
Costs still use `f32::total_cmp`; equal-cost relaxations retain the first
predecessor. Portal/link order, distances, visited counts, budget rejection,
projection errors and complete route reports remain unchanged. This accelerates
the existing midpoint/anchor search; it does not add continuous path smoothing,
background execution or a larger search budget.

The index contains at most 512 region starts, 2,048 directed portal arrivals and
256 link arrivals. Its storage is derived from admitted geometry, omitted from
saves and rebuilt after restoration. Per-query arrays and frontier entries are
bounded by that state count. Reuse `PreparedNavigation` for repeated queries;
the ordinary untrusted-bake entry point validates and builds an index per call.
Preparation consumes additional bounded memory and work; the warm-query
measurement below excludes it. Projection still examines eligible regions.

```sh
node scripts/check-navigation-scaling.mjs test-results/NEW_NAVIGATION_SCALING
```

Use `validate_navigation_mesh` to check an authored mesh without retaining a
bake. It checks the original regions, portals and links in UUID order using
scratch space for at most 16 vertices. Only baking copies polygons and computes
slopes. Both paths report the same first error and source path.

The verifier counts heap allocations during one successful native mesh check,
excluding mesh construction, baking and routing. On December 12, checking the
512-region grid went from 6,084 allocation calls requesting 283,824 bytes to
zero. All four grid sizes must stay at zero. Invalid meshes can still allocate
their diagnostic text. The result appears under `work[].candidate.mesh_validation`.

The shared-cache verifier checks 16/64/256/512-region grids: forward/reverse
routes, equal-cost choices, budget exhaustion, a disconnected exclusion wall
and a rejected goal. Complete route-report digests are pinned to the original
full-scan implementation. Ordinary and prepared queries, plus reconstruction
from JSON-saved bakes, must agree. Native and Node-Wasm results match exactly;
the existing navigation and physical traversal fixtures additionally check
complete snapshots/checkpoints and saved continuation. Native allocation calls
and requested bytes must remain below the original workload's baseline at each
size. Timings are reported separately, without a machine-dependent pass threshold.
No browser, GPU or device claim follows from these CPU checks.

Recorded on the busy development Mac, using three alternating baseline/candidate
process pairs after task-owned builds stopped. Each process warms the queries
and takes five elapsed samples per size; the table reports medians of process
medians for one prepared diagonal route. Complete reports match the original
search in every pair. These are local observations, not portable timing budgets.

| Regions | Original query (ms) | Indexed query (ms) | Original / indexed allocation calls |
| --- | ---: | ---: | ---: |
| 16 | 0.077 | 0.011 | 849 / 86 |
| 64 | 1.294 | 0.067 | 4,046 / 289 |
| 256 | 27.518 | 0.477 | 17,399 / 1,020 |
| 512 | 127.909 | 1.283 | 35,365 / 1,981 |

At 512 regions, requested allocation bytes fell from 1,959,711 to 232,523.
Requested bytes are allocator traffic, not retained heap or RSS. Baking/index
construction, physics, rendering, serialization and multiple actors are outside
these measurements. The [acceptance record](../evidence/navigation-scaling-acceptance.json)
pins the sources, binaries, checks and measurement scope.

### Crowd capacity and measurement

The 3D physical follower and capsule-controller limits are 128 per scene. Local
avoidance retains up to 127 UUID-sorted neighbor observations per agent so saved
steering decisions replay exactly. It samples only agents with overlapping vertical
intervals within `neighbor_distance`, using the same eligibility rule as steering.
Distant observations cannot affect candidate scores and are not cloned into saves. This is a bounded local-steering facility, not
a guarantee that a dense crowd can pass through a narrow opening. Full validation,
solver work and saved neighbor data grow with content; raising capacity does not
establish a frame budget. The dedicated 2D follower limit remains unchanged.

`node crates/engine_physics/examples/verify_navigation_crowd.mjs` checks 100 and
128 physical followers, movement, JSON save continuation, complete native/Wasm
checkpoints and rejection at 129. `cargo run -p engine_physics --example
character_scaling_bench --locked` measures complete CPU ticks at 1/64 controllers
and 128/2,048 total bodies; GPU cost is separate.

## Reserved narrow passages

For explicit one-at-a-time doorway admission, use the opt-in
[reservation-to-navigation bridge](navigation-passages.md). It adds waiting slots,
entry/exit control and lifetime-safe clearing to the existing FIFO ledger. Local
avoidance alone does not provide this coordination.
