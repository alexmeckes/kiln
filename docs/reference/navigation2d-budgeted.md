# Budgeted XY route planning

`PhysicsNavigationBudgeted2dPlugin` makes the existing physical Navigation2D
follower submit captured route jobs and resume pending searches across gameplay
ticks. Published results receive a canonical route verification before acceptance,
as described below. It is opt-in in an application factory. The regular
`PhysicsNavigation2dPlugin`, pure routing API and bundled default factory retain
synchronous planning.

Install the plugins in this order, after the ordinary feature/physics plugins:

```rust,ignore
use engine_core::jobs::{JobLimits, RuntimeJobsPlugin};
use engine_physics2d::{PhysicsNavigation2dPlugin, PhysicsNavigationBudgeted2dPlugin};

builder.add_plugin(RuntimeJobsPlugin {
    limits: JobLimits {
        max_jobs: 64,
        work_units_per_tick: 16,
        max_job_bytes: 512 * 1024,
        max_total_bytes: 4 * 1024 * 1024,
    },
})?;
builder.add_plugin(PhysicsNavigation2dPlugin)?;
builder.add_plugin(PhysicsNavigationBudgeted2dPlugin)?;
```

The explicit byte limits support the full existing 16,384-cell grid bound. Smaller
captures can use smaller limits, including the original runtime-job defaults.
There are still at most 64 followers and 16,384 total navigation cells. This adds
no game rules, implicit collider bake or alternate displacement authority.

## Shared work and result publication

The pure `NavigationRouteJob2d` captures the prepared eligible weighted grid,
explicit world frame, exact endpoints, clearance profile, exclusions, max cost
and original source/preparation hashes. Its saved continuation contains the
complete distances, predecessors, unique binary heap and reconstruction cursor.
It preserves synchronous Dijkstra's minimum entered-cell cost and row-major ties.
A successful result is the same `NavigationRouteResult2d` as synchronous routing,
including exact endpoints, route limits and typed failed-route outcomes.

One work unit performs at most 256 heap-pop/expansion or predecessor reconstruction
operations. An expansion has at most four neighbor relaxations. All route jobs
share `RuntimeJobsPlugin.work_units_per_tick` with other registered jobs; there is
no per-agent quota that multiplies with the number of simultaneous requests.
The runtime-job queue preserves its round-robin ticket cursor across saves.

A follower is `pending/planning` while its job runs or awaits next-boundary result
publication. It has no active route and submits zero one-tick motor intent.
`inspect_navigation2d_request(...).pending` remains true throughout this period.
Once the published result is accepted, ordinary `following`, `arrived`,
`unreachable` and `blocked` outcomes retain their existing meaning. Behavior
conditions read these same states. Physics remains the sole displacement owner.

At most four new capture/admission attempts run per follow boundary across all
followers (`MAX_NAVIGATION_ADMISSIONS_PER_TICK2D`). Further requests report
`pending/admission_budget` and keep zero intent until a later boundary. An attempt
rejected by queue capacity spends its attempt and stops further captures for that
boundary, avoiding repeated large captures against the same full queue. Existing
jobs are still observed and consumed later in the pass without spending capture
allowance. A smaller request that might fit waits until a later boundary; the saved
cursor preserves its next capture opportunity. This separately bounds bursts
of linear input capture and queue admission work. The bound appears in the job
descriptor and is independent of the shared search-unit quota. Capture opportunities
rotate through active followers in UUID order after a saved admission cursor; each
actual attempt, including a capacity rejection, advances it. Repeated requests
from early UUIDs cannot monopolize admission. Inactive followers are skipped, and
a deleted cursor UUID remains a historical lexical continuation point. Restore
and zero-time reconciliation never advance this cursor.

A full queue returns `pending/queue_capacity`; the follower retries admission on
later ticks without charging another automatic replan or consuming a ticket.
It never falls back to synchronous search. Jobs reserve their maximum future
serialized record envelope at submission, so ordinary frontier/result growth
cannot overrun an already admitted queue. A per-record byte limit too small for a
captured request is a configuration error, distinct from transient queue pressure.
The bridge acknowledges consumed or discarded receipts to release capacity.

This is deterministic work budgeting, not a wall-clock execution guarantee.
Preparation and input capture remain bounded linear work outside search units.
Serialization, typed validation, physics and complete-world validation also have
costs. Restoring a pending capture certifies it against current preparation without
executing search. An immutable transient input identity avoids repeating that
certification every gameplay tick; it changes on input replacement and decoding.
Published results receive one complete synchronous canonical-route verification
before the follower accepts them, because a structurally valid saved frontier is
not an optimality certificate. Restoring a completed retained route also performs
the existing canonical verification. These completion/admission costs remain
outside the work quota. Native timings must distinguish these costs from search operations.

## Invalidation, ownership and saves

Before consuming a result, the bridge compares the captured entity incarnation,
request revision, complete policy, source/preparation identities, physical profile,
controller and start position. Changed destination, grid, exclusions, physical
clearance or position cancels and acknowledges obsolete work. A fresh capture is
submitted at a later gameplay follow boundary. Pending-input replacement is not a
completed route's collision retry and does not exhaust its physical replan budget.

Explicit cancellation, disabling, release, component removal and owner destruction
all clean the separate scene ledger, including when the component containing
navigation state has already disappeared. Reusing the same UUID cannot apply an
old incarnation's result. Inherited inactivity retains the exact captured job;
global pause freezes work and publication. Zero-time reconciliation may discard
stale work, but never submits or advances a job or accepts a successful result.
No-op reconciliation preserves the complete checkpoint exactly.

Checkpoints retain jobs, work counters, fairness, pending publication, handles and
the follower's captured request metadata. Restore neither restarts nor replays an
unfinished search. Full-scene dormant archives retain this state through the
runtime-job clock contract. Entity-only transfer does not carry scene-local job
handles: destination startup invalidates transferred pending planning and captures
a fresh destination-world request on its next gameplay tick. Existing live-grid
ownership requirements still apply.

## Verification

```sh
cargo test -p engine_features --test it --locked -- navigation2d_jobs::
cargo test -p engine_physics2d --test it --locked -- navigation2d:: navigation2d_budgeted:: navigation2d_budgeted_fixture::
node scripts/check-navigation2d-budgeted.mjs NEW_DIRECTORY
```

The pure tests compare budgeted search against synchronous routing, including
weighted ties and the full grid capacity. Physical tests cover stopped pending
intent, admission pressure, cancellation, changed input, owner reuse, inherited
inactivity, immutable-input certification and exact saved continuation. The shared
native/Wasm fixture also includes unpublished successful output, pause, an
unreachable goal and two owners continuing through queue backpressure. This
establishes simulation/save equivalence for the tested workloads, not matching
pixels or a device frame-time guarantee. See [the following contract](navigation2d-following.md)
and [runtime jobs](../architecture/runtime-jobs.md) for their existing authority and scheduling
contracts.

## Repeatable CPU measurements

Use the shared SDK target with two build jobs. The first command compares the
old prepared search with the captured algorithm and reports capture, callback
validation and search costs separately. The second compares complete physical
CPU ticks with synchronous and budgeted followers in the same release process.

```sh
CARGO_BUILD_JOBS=2 cargo run --release -p engine_features --example navigation2d_bench --locked -- --paired
CARGO_BUILD_JOBS=2 cargo run --release -p engine_physics2d --example navigation2d_budgeted_bench --locked -- --size 128 --quota 16 --requests 64 --kind open --trials 3
```

The physical benchmark accepts sizes 32–128, quotas 1–4096 and up to ten trials;
optional `--requests` selects 8, 32 or 64, and `--kind` selects `open`, `maze` or
`unreachable`. Omitting those filters runs all nine combinations. Each trial
alternates mode order and checks complete route equality outside timing. Reports
include build-independent admission time, first/peak complete tick time, total
tick duration, completion ticks and queue-capacity waiters. A separate synchronous
run covers exactly the budgeted planning horizon so totals can be compared over
equal tick counts. The original until-ready totals cover different tick counts.
Rendering and device time are excluded. Compare peak work and completion latency
together: spreading work across ticks does not imply a lower total CPU cost or
faster route availability.


### Measured tradeoff

On this arm64 macOS host, the 128×128 open-grid fixture submitted 64 simultaneous
requests with 16 work units per tick. Three same-process trials, alternating the
until-ready mode order, produced these medians:

| Measurement | Synchronous | Budgeted |
| --- | ---: | ---: |
| Peak complete tick while planning | 77.34 ms | 29.73 ms |
| Ticks until all 64 initial routes were published | 1 | 262 |
| Summed tick duration over the same 262-tick horizon | 5,264.69 ms | 5,953.75 ms |

The median planning peak was about 62% lower, with about 13% more summed tick time
at the same horizon. At 60 simulation ticks per second, the last request in this
stress burst waits about 4.37 seconds. The quota therefore needs to match a game's
latency tolerance; this is not a 60 FPS guarantee. The 32×32 cases had roughly
similar equal-horizon totals in the measured run, and smaller bursts can favor
synchronous planning. Movement starts at different times between modes, so even
the equal-horizon totals are complete-workload observations, not isolated search
cost. Timings use a monotonic wall clock around CPU ticks on a shared, busy machine.

The initial implementation repeatedly decoded and validated immutable job inputs
and repeated full captures against a full queue. Payload/validation caches remove
unchanged work, and stopping after the first capacity rejection reduced rejected
attempts in the large fixture from 820 to 207. Neither optimization skips admission
validation or changes the canonical route. See the compact
[acceptance record](../evidence/navigation2d-budgeted-acceptance.json) for checks and artifacts.
