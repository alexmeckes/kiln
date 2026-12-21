# Shared 3D destination searches

`PhysicsNavigationSharedPlugin` lets compatible capsule followers reuse a reverse
destination field. Different starts join the same search; each follower still owns
its request, route cursor and physical movement. This is useful for several actors
heading toward the same exact destination. Synchronous planning remains the default.

Install after the feature/physics plugins and `PhysicsNavigationPlugin`:

```rust,ignore
use engine_core::jobs::{JobLimits, RuntimeJobsPlugin};
use engine_physics::{PhysicsNavigationPlugin, PhysicsNavigationSharedPlugin};

builder.add_plugin(RuntimeJobsPlugin {
    limits: JobLimits {
        max_jobs: 32,
        work_units_per_tick: 16,
        max_job_bytes: 512 * 1024,
        max_total_bytes: 4 * 1024 * 1024,
    },
})?;
builder.add_plugin(PhysicsNavigationPlugin)?;
builder.add_plugin(PhysicsNavigationSharedPlugin)?;
```

Shared and [individual budgeted planning](navigation-budgeted.md) are mutually
exclusive, in either installation order. The selected factory's catalog exposes
`engine.navigation_destination_field3d@1` with its algorithm and limits. Existing
`move_navigation_to`, `cancel_navigation` and `inspect_navigation_request` controls
work unchanged. Only physics moves the character.

## Compatibility and route policy

A field binds the mesh entity's incarnation, original and effective geometry
hashes, exact destination, capsule profile, projection distance, excluded regions
and links, and traversal capabilities. Starts and extraction budgets are excluded
from the sharing key. Nearby but unequal goals do not share a field. Carving uses
the follower's saved obstacle sample, not a new sample during restoration.

The pure API is `PreparedNavigation::capture_destination_field`,
`NavigationDestinationFieldJob`, `certify_destination_field` and the resulting
certificate's `route` method. Capture performs no search. Extraction checks the
start region's exits, follows certified successors and allocates only that path.

This opt-in policy minimizes **reverse-added f32 distance, then hop count, then
successor UUID order**. It does not promise the same ties or last-bit distance as
forward Dijkstra: floating-point addition has a different order. Coordinates and
edge costs are not quantized. Hop count makes zero-length portal cycles terminate.
Directed links retain their direction, entry/exit anchors, clearance, capabilities
and extra cost. A route still walks within convex, capsule-center-safe regions.

For this API, `NavigationRouteRequest.max_visited` bounds extracted route states,
including the start. `route.visited` reports that extraction count (or the exhausted
limit); it does not report a per-follower search that never happened. The shared
field's settled states and operation receipt describe search work separately.
The ordinary synchronous and budgeted APIs keep their existing visited semantics.

## Work and memory bounds

| Work or retention                         | Bound                                               |
| ----------------------------------------- | --------------------------------------------------- |
| Retained running/completed fields         | 8 per scene                                         |
| Subscribers and served route bindings     | Existing 128-follower scene limit                   |
| New field admission attempts              | 2 per follow boundary                               |
| Completed field certification/publication | 1 per follow boundary                               |
| Route extractions                         | 4 per follow boundary                               |
| Search unit                               | At most 256 frontier or predecessor-edge operations |

Saved follower and field cursors rotate admission, extraction and completion
opportunities. High-degree regions yield between predecessor edges. Grouped
arrival lists keep captured storage linear in graph size; the quadratic turn graph
is never materialized. The runtime-job queue reserves each complete envelope and
shares its configured work and byte limits with other job types. A maximum grid's
input, continuation and completion fit the 512 KiB per-job ceiling.

Served routes release their subscription immediately and retain compact source
provenance. A new field may evict idle completed fields without invalidating served
routes. Warm route certificates retain the route, not an otherwise evicted graph.
The cache never evicts a field still serving pending subscribers. Queue/cache
pressure leaves the request pending and emits zero one-tick displacement intent.
Gravity and other physical influences still apply.

`inspect_navigation_shared(world)` exposes current field/subscriber/route counts,
cumulative submissions, completed field operations and extractions, plus the last
follow boundary's work counts. These are deterministic work observations, not CPU
timings or authenticated historical telemetry.

## Cancellation, activity and restoration

The job belongs to the **mesh incarnation**, not the first follower. Cancelling or
destroying one subscriber does not cancel another's search. Removing the last
subscriber cancels and acknowledges unfinished work. Retargeting, changed policy,
controller replacement or source edits discard incompatible membership; an
unchanged goal can reuse a retained completed field. A reused entity UUID never
adopts the preceding incarnation's request. Deleting a referenced mesh still
requires repairing/removing surviving references under the ordinary lifecycle rules.

Global pause freezes queue work/publication. Inactive meshes suspend their field
work; inactive followers skip extraction while active subscribers may continue.
Reconciliation cancels obsolete bindings but never steps jobs, extracts routes or
advances fairness. Captured starts are pre-physics samples; restoration does not
substitute the character's later post-physics position.

Complete saves preserve job continuations, reservations, fields, membership,
fairness and served provenance. Decoded input is recertified against admitted
geometry. Completed labels receive a full Bellman consistency check, including
successor ties and strict hop descent; deserialization or a successful job status
alone is insufficient. One certificate serves all compatible extractions.

A restored route whose field was evicted reconstructs that destination field
read-only. Compatible restored routes reuse that reconstruction during validation;
the temporary restore map is then cleared. No live job is submitted and no tick
advances. This cold restoration cost is outside fixed-tick quotas.

## Checks and performance scope

```sh
cargo test -p engine_features --test it --locked -j2 -- navigation_shared:: navigation_jobs::
cargo test -p engine_physics --test it --locked -j2 -- navigation_shared:: navigation_budgeted::
node scripts/check-navigation-shared.mjs test-results/navigation-shared-run
cargo run --release --locked -j2 -p engine_physics --example navigation_shared_bench
```

Use a fresh output directory. The conformance helper compares complete native/Wasm
snapshots and solver checkpoints across eleven small cases, including different
goals beyond cache capacity, cancellation, destruction/reincarnation, source edits,
pause, inactive meshes/followers and five saved continuation boundaries. It reuses
SDK caches, retains compressed evidence and requires the storage budget; no new
game or GPU/device check is involved in this primitive.

The benchmark alternates synchronous, individual-budgeted and shared planning for
16 fixed followers on 256 regions, with common and unrelated destinations. It
reports first-route latency, peak complete CPU tick, equal-horizon total CPU work,
save size and cold restore time separately. Fixed followers isolate planning from
crowd motion. The shared route policy is explicit; only these fixture distances
are compared within 0.1 mm. This is not a general claim of identical forward paths.

Preparation, carving, admission, serialization, validation and physics remain
outside search-operation quotas. Field certification scans implicit turn edges;
high-degree meshes can make it expensive. Unrelated destinations may cost more
than forward searches because each reverse field explores its reachable graph.
Measure the real workload before opting in. Busy-host times are observations,
not portable thresholds, frame-rate promises or a hard wall-clock budget.

## Recorded acceptance

The November 1 run used three alternating pairs per workload on a busy Mac,
16 followers, 256 regions and 16 work units per tick. No task-owned builds ran
during measurement. Each mode ran the same 31-tick horizon. These are medians
of per-run measurements, not thresholds.

| Goals     | Planner     | All routes (ticks) | Peak CPU tick (ms) | Total CPU (ms) | Save (KiB) | Cold restore (ms) |
| --------- | ----------- | -----------------: | -----------------: | -------------: | ---------: | ----------------: |
| Common    | synchronous |                  1 |              17.85 |         183.06 |      285.7 |             60.37 |
| Common    | budgeted    |                 31 |              10.55 |         250.51 |      286.0 |             65.40 |
| Common    | shared      |                  7 |               7.04 |         179.35 |      401.9 |             98.31 |
| Unrelated | synchronous |                  1 |              17.61 |         189.72 |      282.8 |             65.33 |
| Unrelated | budgeted    |                 31 |               9.92 |         245.46 |      283.0 |             66.66 |
| Unrelated | shared      |                 27 |              12.63 |         270.63 |     1020.5 |            140.44 |

For a common goal, shared planning reduced peak CPU time about 33% and total
CPU work about 28% against individual budgeted searches, with routes ready in
7 rather than 31 ticks. Unrelated goals increased peak CPU time about 27% and
total work about 10%, while retained saves were about 3.6 times larger. Cold
restoration was slower in both workloads. Select this policy for compatible
destinations; it is not an automatic replacement for individual searches.

All eleven native/Wasm cases matched complete snapshots and solver checkpoints
across 45 boundaries each, including continuation from five saved boundaries.
The focused tests reject forged source provenance and orphaned saved routes.
See the [source-pinned acceptance record](../evidence/navigation-shared-acceptance.json) for
raw timing observations, bounds, source identities and verification scope.
