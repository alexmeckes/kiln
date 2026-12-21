# Bounded 3D corridor smoothing

`NavigationAgent.smoothing` opts a physical follower into shorter walking paths
inside its selected corridor. Synchronous, individual budgeted and shared-destination
planning all use the same implementation. Search selection, graph cost, visited
counts, link decisions and the original `NavigationRoute` remain unchanged.

```json
{
  "smoothing": {
    "lookahead": 32,
    "max_portal_tests": 4096
  }
}
```

Add this field to the existing `engine.navigation_agent@1` component through the
ordinary guarded scene edit. Omit it or set `null` to retain midpoint following;
`{}` enables the defaults. No additional plugin is required. Discover the registered
agent and `engine.navigation_agent_state@1` contracts through `engine discover`.
The `path` field on runtime state exposes the derived points and work receipt.
The ordinary CLI route query continues to return the original search report.

Game code can use the pure primitive directly:

```rust,ignore
use engine_features::NavigationPathSmoothing;

let route = prepared.route(&request)?;
let path = prepared.smooth_route(&route, NavigationPathSmoothing::default())?;
```

Only a `found` route from that prepared source is accepted. The primitive checks
projection, corridor connectivity/direction, capsule clearance, exclusions,
traversal capabilities, anchors and surface containment. It certifies that supplied
corridor's geometry, not that an arbitrary caller-supplied route is search-optimal.
Runtime restoration separately validates the original route with its selected planner.

## Geometry and movement authority

The algorithm tries the farthest original waypoint within a bounded lookahead.
A candidate's XZ line must cross every intervening portal, in order, within its
endpoints. Crossing heights interpolate the admitted portal's actual 3D endpoints.
Consecutive crossings stay on their own convex floor surface, so a change of slope
retains a height break instead of drawing a straight chord through the floor.
Ambiguous parallel/collinear intersections or failed containment retain the
original points. Each accepted shortcut must not increase geometric length; a
final whole-path check also rejects accumulation roundoff that increases length.

These are conservative visibility shortcuts within the selected corridor, not a
funnel algorithm or a globally shortest continuous geodesic. Candidates end at
existing gates/anchors; a narrow turn may retain midpoint bends. Surface polygons
already represent capsule-center-safe space. Smoothing does not apply a second
inset or infer clearance from rendering; the authored clearance must be correct.

Jump, drop and ride links split walking runs. Their entry/exit points, direction,
traversal indices and physical launch/landing behavior remain intact. Physics
still owns all displacement, collision response, gravity and support carry.

`NavigationCorridorPath` records:

- `waypoints`: one point for every original crossing gate/anchor, preserving the
  route's segment-region and traversal indexing. The follower consumes every gate.
- `corners`: compact **presentation indices**, omitting points within the geometry
  tolerance of a straight segment. Traversal anchors remain explicit. These are
  not permission to skip physics gates or their surface changes.
- `distance` and `original_distance`: geometric 3D travel lengths, excluding link
  extra costs and search tie policy. The route's original `distance` is untouched.
- `portal_tests`, `shortcuts` and `budget_exhausted`: deterministic construction
  observations, retained with the path. They are not authenticated play history.

Local avoidance retains the original current-region constraint. A physical-only
blocker can still stop progress; it does not silently change declared navigation.
Explicit obstacle closure/carving triggers the existing replanning path. Smoothing
uses that admitted effective geometry and never bypasses collision to reach a gate.

## Work, storage and restoration

Lookahead is `2..64` gates and the portal-test budget is `1..16384`; defaults are
32 and 4096. Exhaustion keeps all remaining original points. There is no unbounded
retry loop and no partial invalid corridor. Input/output remain bounded by the
existing 2,562-waypoint route limit; candidate scratch holds at most 65 points.
Projection and structural validation are separate bounded scans over existing
mesh/route limits, outside the portal-test counter. This is not a wall-clock quota.

The path is built once per admitted route/settings combination. Each follower's
transient certificate reuses it on unchanged ticks without another shortcut search
or extra waypoint-vector allocation. Certificates are removed when their follower
leaves; retained entries are bounded by the existing 128-agent scene limit.
Synchronous planners can construct multiple paths in one tick. Budgeted/shared
planners retain their existing publication/extraction caps; smoothing adds work
outside their search-operation quotas.

Complete saves retain the path, crossing cursor, sampled settings, original route,
obstacle samples and physics receipts. Certificates are excluded. Cold restore
reconstructs the path from the original route and **saved** effective geometry,
compares the complete result and checks the recorded movement target. Forged or
missing paths are rejected atomically. A pending policy/obstacle edit does not
rewrite the sampled history during restoration. Changing smoothing settings
replans on the next follow tick; cancellation clears the path at the same boundary
as its route. Pause does not advance either.

## Repeatable checks

```sh
cargo test -p engine_features --test it --locked -j2 -- navigation_smoothing:: navigation::
cargo test -p engine_physics --test it --locked -j2 -- navigation_smoothing::
node scripts/check-navigation-smoothing.mjs test-results/navigation-smoothing-NEW
cargo run --release --locked -j2 -p engine_physics --example navigation_smoothing_bench
```

The fixture covers straight/narrow/corner corridors, adjoining slopes, jump/drop
anchors, work exhaustion, malformed inputs and a maximum-size corridor. Physical
cases exercise all three planners, a moving collider plus explicit navigation
obstacle, pause/cancel, four fixed saved continuation points, and additional saves on the
first observed airborne frame for physical jump/drop traversal. The parity helper
compares complete native/Wasm reports, snapshots and solver checkpoints, one case
at a time, and retains compressed evidence using the warm SDK cache. It creates no
new game or private target and makes no GPU/device claim.

The benchmark records path length, presentation corners, retained physical gates,
portal work, construction CPU time, full physical tick CPU time, arrival latency,
save size and cold restoration separately. It alternates enabled/disabled following
on the same 180-tick fixture. Busy-host timings are observations, not portable
thresholds or promises of an FPS improvement.

## Recorded acceptance — November 1

The fixture passed 32 exact native/Wasm geometry reports and eight physical
cases across 1,440 full snapshot/solver-checkpoint boundaries. Restored runs
continued from four fixed points and the first observed airborne frame for
jump/drop cases. The 53 focused tests include forged-path rejection and a saved
policy change awaiting its next follow tick.

Three alternating enabled/disabled pairs on a busy Mac used 180 ticks each, with
no task-owned builds running during measurement:

| Following | Arrival tick | Peak CPU tick (ms) | Total CPU (ms) | Save bytes | Cold restore (ms) |
| --------- | -----------: | -----------------: | -------------: | ---------: | ----------------: |
| Midpoints |           95 |              0.524 |         46.649 |      24615 |             1.233 |
| Smoothed  |           87 |              0.365 |         47.622 |      23979 |             1.173 |

The smoothed follower arrived eight ticks earlier; equal-horizon CPU work was
about 2% higher. This is a path-quality/arrival benefit, not an FPS improvement
claim. Saves represent different physical trajectories and event/contact state;
the smaller observed total save does not mean the extra path costs no storage.

For 8/64/512-region straight corridors, median construction time over 25 calls
was 3.0/25.2/260.1 microseconds. Display corner counts fell from 9/65/513 original
waypoints to 2/3/4; physical gate counts remained unchanged. The 512-region case
used 496 portal tests. Narrow passages conservatively retained their original
geometry; slope breaks and jump/drop/ride anchors remained explicit.

[Source-pinned acceptance](../evidence/navigation-smoothing-acceptance.json) records complete
benchmark samples, binary/source hashes, work bounds and the scope of each check.
