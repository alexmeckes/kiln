# Shared destination XY route planning

`PhysicsNavigationShared2dPlugin` is an explicit alternative to the individual
[budgeted planner](navigation2d-budgeted.md). It shares one captured reverse
Dijkstra field between compatible physical Navigation2D followers. The regular
synchronous bridge and individual budgeted plugin retain their existing default
behavior and forward-search tie policy. Installing both planning extensions is
an error.

```rust,ignore
use engine_core::jobs::{JobLimits, RuntimeJobsPlugin};
use engine_physics2d::{PhysicsNavigation2dPlugin, PhysicsNavigationShared2dPlugin};

builder.add_plugin(RuntimeJobsPlugin {
    limits: JobLimits {
        max_jobs: 64,
        work_units_per_tick: 16,
        max_job_bytes: 512 * 1024,
        max_total_bytes: 4 * 1024 * 1024,
    },
})?;
builder.add_plugin(PhysicsNavigation2dPlugin)?;
builder.add_plugin(PhysicsNavigationShared2dPlugin)?;
```

Install the normal feature/physics plugins first. The same
`NavigationAgent2d`, request controls, behavior conditions, movement receipts and
[physical following contract](navigation2d-following.md) apply. A pending member
has no active route and submits zero one-tick motor intent. Physics alone moves
its circle motor. This extension introduces no game rules, collider bake,
crowd reservations or alternate movement authority.

## Identity and deterministic work

A field is keyed by the live grid entity incarnation, exact source and prepared
content hashes, and exact world destination. Prepared identity includes the
physical clearance profile and complete explicit/carved exclusions. Different
starts, speed, arrival radius, retry policy and `max_cost` can share a field;
those policies remain bound independently to each follower incarnation and
request revision. Changing its start or complete policy invalidates a pending
member before any result can apply. Changed map/frame/profile/exclusions or grid
incarnation invalidate incompatible work.

The reverse field stores minimum *forward entered-cell* costs to the goal. An
expansion traversing a reversed edge pays the current cell's weight. One runtime
job work unit settles at most 256 cells with at most four neighbor relaxations
per cell. A unique indexed binary heap performs bounded decrease-key updates.
All registered jobs share the normal runtime-job work quota and saved ticket
fairness. No subscriber launches an additional search.

At most four new-field admission attempts run per gameplay follow boundary.
A queue rejection spends its attempt and stops further new captures at that
boundary. Joining an already retained compatible field consumes no new-field
admission. At most four members extract a result per boundary, each walking at
most 513 route cells before returning a route-limit outcome. A saved UUID cursor
rotates capture and extraction opportunities; deleted cursor UUIDs remain
historical lexical continuation points. Exhausted admission or queue capacity
stays pending without a synchronous fallback or repeated collision-replan charge.

There are at most eight retained running/ready/completed fields, 64 subscribers
and 64 served-route bindings. Preparing a field, validating a completed field
and serialization remain bounded work outside job search units. A completed
field receives one linear Bellman certificate against its exact admitted graph.
Per-member extraction checks endpoints, cost limit and route capacity without
running forward Dijkstra. These are deterministic operation limits, not a
wall-clock or frame-rate guarantee.

## Ties and completed-field retention

Among equally optimal successors, extraction chooses the row-major next cell.
This explicit reverse-field contract can choose a different optimal route from
legacy forward Dijkstra. Exact endpoints, weighted minimum cost, clearance and
capacity rules still apply. Equal-cost paths can have different numbers of
cells, so a contrived tie across the 512-cell bound can produce a different
`route_limit` outcome. Tests comparing successful paths should compare optimal
cost and the declared shared route, without requiring legacy cell-list equality.
Legacy saved routes continue to use their original canonical validation unless
an explicit saved shared-route binding selects this contract.

A served follower releases its active field membership immediately after
extraction. Its compact route provenance and transient immutable certificate
retain the shared route contract while it moves. Fields with no unserved members
may be evicted before another field is admitted, even when previously served
followers are still moving. This allows 64 unrelated destinations to progress
through an eight-field cache. Unreferenced running jobs are cancelled and
acknowledged immediately. Idle completed fields are reusable until source changes
or a later admission evicts them; they never grow past the eight-field bound.

`inspect_navigation_shared2d` exposes running/completed field counts, unserved
subscribers, served-route bindings and cumulative submissions, completed fields,
completed search work units and result extractions. Completed work units follow
the field algorithm's exact `max(1, ceil(settled_cells / 256))` count. In-flight
work remains observable through the normal typed job API.

## Lifetimes, inactivity and restoration

The grid incarnation owns the job. Removing, cancelling or releasing its first
subscriber cannot cancel another member's shared work. Destroying/replacing the
grid invalidates the field even if a replacement has identical authored content.
Each subscriber and served-route binding separately pins its own incarnation;
reusing a follower UUID never applies the preceding incarnation's result.
Component removal and entity destruction clean the separate saved scene ledger.

Inherited inactive followers retain their exact pending binding but receive no
result extraction until active again. Field computation follows the grid owner's
activation through the existing runtime-job contract; it can therefore complete
while a subscriber is inactive. An inactive unserved member still reserves its
field slot. Global gameplay pause freezes both search and follower publication.
Zero-time reconciliation can cancel stale work, but never submits, advances,
extracts or accepts successful output, and never advances fairness counters.
No-op reconciliation preserves checkpoint bytes.

Checkpoints save unfinished jobs and their exact progress, unpublished successful
outputs, all ready/unserved fields, member bindings, fairness, served-route
provenance and the finite idle completed-field cache. Restore validates the
original source/preparation and incarnation bindings; pending work is never
restarted or silently repinned. Immutable transient certificates are not saved.
Restored ready fields rebuild their linear Bellman certificate once per field.
For already served routes whose field was evicted, restore rebuilds and certifies
a reverse field from their exact guarded source for route verification only.
Compatible served routes share that transient verification certificate. This
restore cost sits outside gameplay search units and does not alter simulation
state, readiness, counters or later job scheduling. Ordinary cloned candidates
retain their exact immutable certificates.

Entity-only transfer does not carry scene-local field memberships. A destination
scene invalidates transferred pending planning and captures its own request at a
later real gameplay boundary, under the ordinary live-grid travel rules.

## Checks

```sh
cargo test -p engine_features --test it --locked -- navigation2d_destination_field::
cargo test -p engine_physics2d --test it --locked -- navigation2d:: navigation2d_budgeted:: navigation2d_shared:: navigation2d_shared_fixture::
node scripts/check-navigation2d-shared.mjs test-results/shared-navigation-NEW
```

The pure tests cover reverse weighted cost, deterministic ties, endpoint failures,
clearance, route limits and rejected label corruption. Physical tests exercise
shared admission, per-member cost limits, first-subscriber release, planner
exclusivity, zero-time cancellation and exact restored continuation. The shared
native/Wasm fixture and benchmarks record additional bounded-queue, field-eviction
and many-follower evidence; CPU timings exclude rendering and device behavior.

## Repeatable measurement

```sh
CARGO_BUILD_JOBS=2 cargo run --release -p engine_physics2d --example navigation2d_shared_bench --locked -- --size 128 --requests 64 --quota 16 --kind open --goals shared --trials 3
CARGO_BUILD_JOBS=2 cargo run --release -p engine_physics2d --example navigation2d_shared_bench --locked -- --size 128 --requests 64 --quota 16 --kind open --goals unrelated --trials 3
```

The benchmark rotates synchronous, individual-budgeted and shared modes within
one release process. It checks optimal cost, clearance and exact endpoints outside
timed complete CPU ticks, then repeats all three modes over the longest planning
horizon. Reports retain individual tick samples, readiness, actual field/job
counts, serialized checkpoint bytes and complete checkpoint restore timing. The
chosen cases exclude the documented route-limit tie boundary. Additional `weighted`
and `unreachable` cases and smaller 32–128 grids probe different search shapes.
Movement starts at different ticks between modes, so matched-horizon totals are
complete-workload observations, not isolated search cost. Rendering and device
work are excluded. Shared destinations should reduce repeated
search work; unrelated goals receive no such promise. Keep peak tick cost, total
CPU time, route latency and restore cost visible together.

### Measured tradeoff

Three paired release trials on the arm64 macOS development host used a 128×128
open grid, 64 simultaneous physical followers and 16 job work units per tick.
Another workspace was compiling during part of this measurement; wall-clock
medians are observations, while work counts and readiness ticks are deterministic.

| Request pattern / measurement | Synchronous | Individual budgeted | Shared fields |
| --- | ---: | ---: | ---: |
| Same goal: peak complete CPU tick | 84.27 ms | 48.59 ms | 26.39 ms |
| Same goal: all routes ready | 1 tick | 262 ticks | 21 ticks |
| Same goal: summed CPU ticks over matched 262 ticks | 5,841.37 ms | 6,095.57 ms | 5,477.92 ms |
| Same goal: job searches / work units | — | 64 / 4,160 | 1 / 64 |
| Same goal: completed checkpoint / restore | 649 KB / 233.23 ms | 653 KB / 198.57 ms | 815 KB / 365.04 ms |
| Unrelated goals: peak complete CPU tick | 54.51 ms | 29.28 ms | 46.50 ms |
| Unrelated goals: all routes ready | 1 tick | 175 ticks | 265 ticks |
| Unrelated goals: summed CPU ticks over matched 265 ticks | 5,450.52 ms | 7,106.17 ms | 7,888.47 ms |
| Unrelated goals: job searches / work units | — | 64 / 2,753 | 64 / 4,096 |
| Unrelated goals: completed checkpoint / restore | 514 KB / 188.14 ms | 518 KB / 178.58 ms | 1,603 KB / 590.54 ms |

Shared goals reduced the measured median planning peak about 46% versus individual
jobs, and final route latency from about 4.37 seconds to 0.35 seconds at 60 ticks
per second. The shared planner searches the whole reachable destination field;
unrelated goals do more work than per-start search, and served-route validation
adds restore cost. Use this opt-in plugin when followers commonly share exact
destinations and clearance. It is not a universal replacement or a 60 FPS claim.
The benchmark retains per-trial samples rather than treating timing as a portable
hard threshold. See the [acceptance record](../evidence/navigation2d-shared-acceptance.json).
