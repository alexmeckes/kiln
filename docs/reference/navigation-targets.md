# Entity-targeted navigation

`PhysicsNavigationTargetsPlugin` adds lifetime-safe target following to the
existing 3D walking follower. It samples a target's composed world position and
submits bounded point requests; physics still owns every displacement. Target
selection, combat range, escort rules and recovery policy remain game code.

Install it after `PhysicsNavigationPlugin`. It also composes with
[budgeted](navigation-budgeted.md) or [shared](navigation-shared.md) planning,
[corridor smoothing](navigation-smoothing.md), and optional
[reserved passage bindings](navigation-route-passages.md). Passage and target
plugins can be installed in either order after their own prerequisites.

```rust,ignore
builder.add_plugin(PhysicsNavigationTargetsPlugin)?;

// Call before navigation.targets.prepare, from game policy or an edited candidate.
let request = follow_navigation_target(world, follower_id, target_id)?;
let observation = inspect_navigation_target(world, follower_id)?;

// Existing point controls release target mode. Inside a door, cancellation clears.
cancel_navigation(world, follower_id)?;
```

A follow call captures **both entity incarnations** and allocates a target request
number. It cancels the previous point/target trip through the existing navigation
owner. The first target destination is submitted at an eligible preparation tick.
Reissue explicitly to change targets, capture a replacement incarnation, apply new
settings or retry an unchanged failed target. A destroyed/recreated UUID never
silently substitutes for the captured entity.

## Discoverable settings

The selected factory registers `engine.navigation_target_settings@1` with its
fields, public controls, lifetime and budget contract. Discover that descriptor
through `engine discover`. This optional component belongs on the **follower**;
it configures a follow command and does not start one merely by being present.
Absent settings use these defaults:

```json
{
  "offset": [0.0, 0.0, 0.0],
  "stopping_distance": 0.5,
  "resume_distance": 0.8,
  "movement_threshold": 0.25,
  "update_interval": 15
}
```

The offset uses world axes from the target's composed **transform origin**. For a
capsule whose origin is above its feet, specify the appropriate downward offset
or follow a foot anchor. Offset rotation, prediction and steering around the
target are not implicit.

Stopping distance is 0.01–2 metres and must cover the follower's existing arrival
radius. Resume distance must be greater than stopping distance and at most 10
metres. Movement threshold is 0.001–100 metres; interval is 1–3,600 simulation ticks.
The component and public command validate these bounds. Reissue follow when
changing settings during active tracking. The layer never changes the agent's
arrival radius, including passage staging tolerances.

## Observation and stopping

`inspect_navigation_target` exposes the target request number, actor/target
lifetimes, phase, sampled point, last issued point, last update tick, update count
and whether it currently waits for its owned passage. Target identity remains
stable across point updates. `inspect_navigation_request` continues to describe
the latest logical point request; its revision can advance as the target moves.

- `following`: tracking the captured target. The existing navigation observation
  distinguishes pending search, travel, blocked and unreachable outcomes.
- `holding`: the follower reached the final corridor region and lies within the
  stopping distance and the controller's vertical tolerance. It cancels further
  navigation intent and resumes only outside the larger resume distance (or
  vertical tolerance). Small target jitter does not repeatedly start new trips.
- `waiting_for_target_exit`: the sampled point lies inside a bound passage's
  reserved interior. The follower waits without requesting that destination.
  Reserved interiors are transit space; this layer does not park actors there.
- `lost`: target incarnation expired, became inactive or lost its transform. This
  is latched; restoration or reactivation does not reacquire it automatically.
- `cancelled`: an explicit point move or navigation cancellation released tracking.
  The receipt remains inspectable until that follower expires or a new follow call.

Stopping uses planar distance plus the controller's existing vertical tolerance,
and requires the final accepted corridor region. It does not establish line of
sight or permission to interact/attack. It submits zero navigation intent while
holding; gravity, external forces and platform motion retain their usual authority.

## Passage handoff and bounded work

Policy runs before `navigation.targets.prepare`, which runs before passage
admission and `navigation.follow`. A target moves independently while a ticket is
owned: the layer saves its latest point and lets the existing FIFO/physical
clearance contract finish. It does not cancel/reacquire the ticket for every
position sample. Explicit cancellation, retargeting and target loss still use safe
physical clearing.

After clearance, a changed target withdraws the obsolete continuation **before**
it can select another passage. If its update interval or the scene budget is not
ready, it waits with no destination. This prevents reverse-door loops even with a
long interval. A target still inside a reserved interior produces the explicit
waiting phase until it exits. Existing limits around accessible staging lanes,
parked bodies and multi-passage deadlocks remain unchanged.

Each tick samples at most 128 retained followers and prepares the at-most-16 bound
interiors once. It admits at most **eight target destination updates**, rotating
from the last served actor. Both minimum interval and target movement threshold
apply. A sub-threshold move that leaves the old goal arrived outside stopping range
may request a bounded catch-up. Holding/loss cancellation is not deferred behind
search budgets. Disabled/inactive followers issue no target destinations.

An actual pending asynchronous search finishes before a newer target point is
submitted. Ordinary unsampled point requests do not block replacing a stale
passage continuation. Unchanged blocked/unreachable destinations are not retried
every frame; existing follower retry bounds apply. Game code can explicitly retry.

The eight-update cap covers this layer's point submissions, not every path search
in the scene. Passage handoffs, explicit commands and normal invalidation still
use the selected planner's own budget. Shared-field reuse requires exact compatible
points; nearby but unequal targets do not automatically share a search.

## Saves and verification

`engine.navigation_targets@1` retains at most 128 records and 512 KiB: captured
lifetimes/settings, monotonic request serial, phase, last sample, issued point and
navigation revision, update clock/count, prior passage ownership and fairness
cursor. Destroyed followers are retired at preparation. Navigation samples carry
their target request marker, so an orphaned or substituted saved owner is rejected.
Restore validates references, sample arithmetic, clocks and point ownership without
resampling targets, restarting searches or reacquiring tickets. Saves require a
compatible simulation identity.

The [fixture](../../crates/engine_physics/examples/support/navigation_target_fixture.rs)
extends the existing two-door layout. Fixture input messages move a target through
both doors, pause with small position jitter, reverse direction and replace the
target UUID. It checks actual completed passages, stable tickets, bounded updates,
inside cancellation, pause and cold JSON continuation under native and Wasm.

```sh
cargo test --locked -j2 -p engine_physics --test it -- navigation_targets::
node scripts/check-navigation-targets.mjs test-results/navigation-targets-RUN
```

Native tests additionally cover offsets under a parent, invalid settings, forged
saves, actor/target replacement, disabled followers, ordinary point override,
20-follower update fairness, target loss inside a door and stale continuation with
a 3,600-tick update interval. The helper requires a fresh output directory, 12 GiB
free and evidence within the 8 GiB budget. It reuses SDK caches and calls
`finish_proof` in `finally`; it creates no new game or private Cargo target.
These are CPU simulation checks, not browser/GPU, audio or FPS evidence.

## Recorded acceptance

The November 1, 2026 run passed 51 focused native tests and exact native/Wasm
comparison across **8,331 checkpoint boundaries** in six cases. The main moving
target trip completed four passage crossings in 1,579 boundaries with **14 target
point updates**, 1,006 stable-ticket samples and 40 holding-jitter samples. Budgeted,
shared and smoothed cases also completed the outward and return trips; cancellation
and pause have separate cases. Per-actor interval and scene update-cap assertions
complement these observed counts.

Native all-target/Wasm Clippy, formatting, current CLI/production Wasm builds and
local documentation targets pass. The
[source-pinned acceptance record](../evidence/navigation-targets-acceptance.json) contains the
case summaries, hashes and bounded cleanup receipt. Seven completed debug
executables were removed (about 744 MiB allocated); the CLI hash stayed unchanged
and its help check passed. SDK dependencies, release proof, parent host fixtures,
reports and saves remain, and evidence stays within its 8 GiB budget. Retained
evidence describes these recorded sources, not later changes.
