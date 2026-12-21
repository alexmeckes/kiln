# Budgeted 3D route planning

`PhysicsNavigationBudgetedPlugin` lets the existing capsule follower spread route
searches across fixed ticks. Install it explicitly in the application factory;
ordinary `PhysicsNavigationPlugin` and pure `PreparedNavigation::route` remain
synchronous. This changes planning latency, not physics or game policy.

After the ordinary feature and physics plugins, install:

```rust,ignore
use engine_core::jobs::{JobLimits, RuntimeJobsPlugin};
use engine_physics::{PhysicsNavigationPlugin, PhysicsNavigationBudgetedPlugin};

builder.add_plugin(RuntimeJobsPlugin {
    limits: JobLimits {
        max_jobs: 32,
        work_units_per_tick: 16,
        max_job_bytes: 512 * 1024,
        max_total_bytes: 4 * 1024 * 1024,
    },
})?;
builder.add_plugin(PhysicsNavigationPlugin)?;
builder.add_plugin(PhysicsNavigationBudgetedPlugin)?;
```

The queue is shared with other [runtime jobs](../architecture/runtime-jobs.md). Choose its limits
for the application's complete workload. A request reserves its input and maximum
continuation/result envelope at admission. Queue pressure is recoverable; a
per-record limit smaller than the captured request is a configuration error.
Existing mesh, follower and visited-state limits still apply. This does not add
implicit collider baking, crowd guarantees or another movement authority.

## Work and observable states

The pure `NavigationRouteJob` captures exact projections, filtered indexed
adjacency, portal/link costs and source identity from `PreparedNavigation` without
running a search. Its saved continuation includes the frontier, labels,
predecessors, partial expansion and reconstruction cursor. Minimum costs, UUID
ties, visited counts and failed-route reports match synchronous routing exactly.
One work unit executes at most 256 frontier, edge or predecessor operations;
a high-degree region yields between edges. The runtime queue rotates work across
jobs using its saved cursor and publishes results at the next admitted boundary.

The follower also limits work that is outside that search quota:

| Boundary work | Shared limit per scene per follow tick |
| --- | --- |
| Capture/admission attempts | 2 |
| Canonical completed-route validations | 1 |

Independent saved UUID cursors rotate admission and completion opportunities.
A full queue spends the attempted admission and stops further captures that tick.
Already completed jobs can still be accepted. Inactive owners are skipped; deleted
cursor UUIDs remain lexical continuation points. Neither restoration nor zero-time
reconciliation advances these cursors or performs search work.

`inspect_navigation_request(...).pending` remains true while planning waits. The
follower has no active route and submits zero one-tick displacement intent; gravity
and other physical influences still apply. `NavigationAgentState.reason` explains
which stage is pending:

- `planning`: queued, searching or awaiting runtime-job publication.
- `admission_budget`: this boundary's capture allowance is exhausted.
- `queue_capacity`: the shared queue cannot admit the capture yet.
- `completion_budget`: a completed route awaits its canonical validation turn.
- `source_changed`: reconciliation discarded an obsolete producer; a later follow
  boundary can capture the new request.

After acceptance, existing `following`, `arrived`, `unreachable` and `blocked`
semantics apply. `navigation_planning_work(world)` exposes the most recent follow
boundary's attempt/completion counts, also included in checkpoint state. The job
registration descriptor advertises the operation and admission/completion limits.

## Cancellation and saves

Captures bind the owner's entity lifetime, request revision, settings, capsule
controller, start/goal and effective geometry. Retargeting, removing/disabling a
follower, replacing its mesh/controller, changing sampled obstacles, moving its
start or destroying its lifetime invalidates obsolete work. Consumed/cancelled
receipts are acknowledged to release reservations. Reusing a UUID never adopts
an earlier incarnation's job. Entity-only transfer does not transfer the scene's
planner ledger; a pending transferred follower requests fresh planning.

Global pause freezes work and publication. Inactive owners retain their captured
continuation and last physical receipt without advancing it. Reactivation uses a
fresh current request. A snapshot's captured start is the **pre-physics** sample;
restore does not replace it with the post-physics capsule position. Any subsequent
movement is reconsidered by the next follow boundary.

Complete checkpoints preserve queue records, reservations, fairness cursors and
producer bindings. Restore reconstructs immutable preparation and certifies the
capture against admitted geometry and saved obstacle samples, without stepping
jobs. Transient input identities avoid repeating this certification during normal
ticks; decoded or replaced inputs require certification again. Structural
continuation validation is not an optimality certificate: before accepting a
completed output, the follower compares its full report with one synchronous
canonical query. A forged producer binding rejects atomically.

## Cost and verification

This is deterministic work budgeting, **not a wall-clock deadline**. Preparation,
carving, capture, serialization, structural validation, physics and world validation
have costs outside the search quota. Completion still runs a whole canonical
query, with at most one accepted result per tick. Lower quotas trade planning delay
and repeated validation work for less simultaneous search work. Measure complete
ticks before enabling this for a workload; do not infer FPS from operation counts.

Focused checks:

```sh
cargo test -p engine_features --test it --locked -j2 -- navigation_jobs::
cargo test -p engine_physics --test it --locked -j2 -- navigation_budgeted:: navigation_conformance:: navigation_advanced::
node scripts/check-navigation-budgeted.mjs test-results/navigation-budgeted-run
cargo run --release --locked -j2 -p engine_physics --example navigation_budgeted_bench
```

Use a fresh verifier output directory and allow 12 GiB free. The verifier reuses
the SDK's native/Wasm caches and writes compressed observations and `report.json`.
Eight small CPU-only trials cover shared capacity, completion fairness,
geometry edits, retarget/cancel, destruction/reincarnation, pause, inactivity and
saved continuation. Native and Wasm compare entire snapshots and solver checkpoints
exactly. Pure tests cover directed traversal, high-degree expansion and a maximum
512-region grid's reserved envelope. No new game or GPU/device acceptance is involved.

The release benchmark uses 16 followers on 256 regions, alternates synchronous and
budgeted ordering for three pairs (16 work units by default; pass a positional
work-unit count after `--` to compare another quota), and checks identical first-route reports. It
reports complete CPU tick peaks, time until all first routes arrive and total CPU
work over equal horizons separately. Busy-host timings are observations, not a
hard regression threshold. See the recorded [acceptance](../evidence/navigation-budgeted-acceptance.json)
for the measured build and scope.

## Recorded workload

On the busy development Mac, three alternating pairs per quota produced these
median **complete CPU tick peaks** for 16 followers on 256 regions. Each pair
verified identical first-route reports. All-route latency counts fixed ticks;
individual routes become available earlier.

| Shared work units/tick | Synchronous peak | Budgeted peak | All first routes ready | Equal-horizon CPU total: synchronous / budgeted |
| --- | --- | --- | --- | --- |
| 4 | 13.60 ms | 6.93 ms | 97 ticks | 461.87 / 464.65 ms |
| 16 | 13.78 ms | 8.22 ms | 31 ticks | 159.19 / 197.21 ms |

Synchronous planning produces all routes in one tick. At 60 Hz, 31 ticks is about
0.52 seconds and 97 ticks about 1.62 seconds. The 16-unit setting reduced the peak
by about 40% but increased equal-horizon CPU work by about 24%; the 4-unit setting
reduced the peak by about 49% with roughly unchanged equal-horizon CPU work, at
higher latency. These are different operating points, not a universal speedup.
The example factory uses 16 units; tune it against actual gameplay. Rendering is
excluded, and host contention can change timings. Deterministic caps and exact
state equality are the repeatable checks; elapsed time is reported separately.
