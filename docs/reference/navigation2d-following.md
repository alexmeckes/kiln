# Continuous XY navigation following

The dedicated 2D follower connects [explicit world XY grids](navigation2d.md) to
[the swept circle motor](top-down2d.md). It owns motor intent; `physics2d.step`
remains the only displacement authority. It supports top-down games, independently
of the 3D capsule follower and platformer jumping/support policy.

## Components and controls

Install `Physics2dPlugin`, `FeaturesPlugin` and `PhysicsNavigation2dPlugin`. The
bundled runtime installs the bridge when a composed world contains
`engine.navigation_agent2d@1`. Add that component to a valid top-down circle motor:

```json
{
  "grid": "d2d20000-0000-4000-8000-000000000002",
  "destination": [6.5, 4.5],
  "speed": 4,
  "arrival_radius": 0.05,
  "enabled": true,
  "excluded_cells": [],
  "max_cost": 16384000,
  "blocked_timeout_ticks": 120,
  "replan_interval_ticks": 30,
  "max_replans": 3
}
```

This example starts with a destination and speed 4. When omitted, `destination`
defaults to `null` and `speed` to 2; the other policy settings use their defaults.
Supply a valid grid UUID before admission.

`grid` references an entity containing `GridMap` and `NavigationGrid2d`. The frame
uses minimum world XY origin, +X columns and +Y rows, independent of its owner's
transform. The map must represent the intended navigable space; colliders and
`GridOccupant` do not silently carve or modify it.

Speed is 0.01–100 m/s and no greater than the motor's `max_speed`.
Arrival radius is 0.001–1 world meters. Timing settings are 1–3,600 ticks, and
`max_replans` is 0–16 automatic retries per explicit request. At most 64 followers,
16 grids and 16,384 total navigation cells are supported. Each follower may exclude
at most **256 cells**; large static closures belong in `GridMap.costs`. The pure
offline routing API accepts the larger full-map exclusion budget.

Use `move_navigation2d_to(world, id, [x,y])` and `cancel_navigation2d(world, id)`
before `navigation2d.follow`. Both return a monotonically increasing request
revision. A fresh same-goal request retries immediately and resets its automatic
replan budget. Re-enabling a disabled follower starts a fresh planning activation
with a new retry budget while preserving its explicit request revision. Direct
authored policy edits remain observable but can wait for `replan_interval_ticks`;
stale policy never continues moving while waiting.

Call `inspect_navigation2d_request` for compact request identity, pending state,
destination and typed status/reason. Inspect `engine.navigation_agent_state2d@1`
for the full route/cursor, bounded counters, sampled input and actual motion.
A direct destination clear does not fabricate an explicit cancel request.

## Clearance, progress and collision

The follower derives radius from the **actual composed physical circle** and skin
from `TopDownController2d`. An authored smaller clearance cannot bypass geometry.
The planner uses a conservative square footprint with half-extent radius plus
skin; this deliberately rejects some paths a circle could geometrically fit.
Routes contain at most 512 cells and 514 exact start/center/goal points.

The planner checks actual endpoint links, including same-cell requests. The
follower checks the conservative swept footprint from its actual position to the
next waypoint and limits speed to remaining waypoint distance per tick. It never
snaps actors to a center or claims arrival merely because endpoints share a cell.
Physical obstacles can stop or slide the motor even when the authored grid allows
a route. Initial overlap becomes `blocked/initial_overlap`. Consecutive ticks
without waypoint progress eventually become `blocked/collision_timeout`; retries
are limited and cannot alter the map implicitly.

The serial order is:

1. Game policy and `features.behavior` issue requests.
2. `navigation2d.follow` plans and submits one-tick XY velocity.
3. `physics2d.step` sweeps, publishes the actual receipt and consumes that intent.
4. `navigation2d.complete` validates the receipt and updates navigation state.

Completion requires matching tick, request revision, sampled policy, source,
physical profile, starting position, intent mode and requested displacement. A
conflicting write between submission and physics faults the session. Even an
identical velocity rewritten as held intent is distinguishable through receipt
mode. Completion never edits the motor after physics. Terminal, disabled,
no-destination and cancelled followers submit zero future movement.

## Removal, saves and world travel

Call `release_navigation2d(world, id)` before physics to remove both follower and
runtime state, clear queued intent and release ownership. Update any behavior
bindings requiring that agent in the same complete edit. Manual controls may run
after release in the same tick. Disable/cancel retain ownership; release hands it
to another controller.

The scene-scoped `engine.navigation_ownership2d@1` ledger is serialized separately
from both follower components. Removing both components cannot hide an outstanding
command: follow or zero-time reconciliation cleans the ledger before physics. If
the motor/controller are also removed, cleanup clears the remaining body's old
solver velocity before it returns to ordinary kinematic velocity authority. Raw
removal after follow violates ordering; explicit release is the supported hand-off.

No-op reconciliation preserves all receipts, clocks and samples exactly. A changed
grid or physical clearance invalidates the current route and stops future intent,
while retaining the preceding completed sample as history. It neither consumes a
pending request nor fabricates a completion. Save restore reconstructs bounded
derived caches and recomputes retained routes against their exact source/query.
The [private lookup key](../history/navigation-cache-work.md) avoids JSON construction on
warm lookups; it never replaces the canonical source/preparation hashes in saves.

Additive world changes retain the ownership ledger. Base-scene travel rebuilds it
from the destination's active follower components, preserving persistent request
state and receipt clocks. The authored `NavigationAgent2d.grid` is a live entity
reference: a persistent actor must carry its grid in the closed group, or explicitly
rebind/remove that component before travel. Old route hashes, sampled grid UUIDs
and completed collision UUIDs are historical provenance and do not force old-world
entities to travel.

## Behavior capabilities and checks

Register `register_navigation2d_behaviors` before installing the behavior registry
and `FeaturesPlugin`. Commands are `navigation2d.move_to` with scalar `x`/`y`
arguments and `navigation2d.cancel`. Conditions are `arrived`, `blocked`, `failed`,
`following`, `pending` and `cancelled`, prefixed with `navigation2d.`. Conditions
consume matching completed outcomes; a pending request cannot report an old arrival.

```sh
cargo test -p engine_physics2d --test it --locked -- navigation2d:: top_down::
node crates/engine_physics2d/examples/verify_physics2d.mjs
```

The shared exact proof includes arrival, physical blockage, unreachable goals,
pending cancellation and same-cell motion, with restored continuation and complete
native/Wasm solver state comparisons. Moving-obstacle avoidance, dynamic map
carving and local crowd steering are explicit opt-in extensions in [navigation expansion](navigation-expansion.md). Cooperative global route planning remains unsupported. [Platformer routing](platformer-navigation2d.md) uses a separate explicit graph and capsule motor.
