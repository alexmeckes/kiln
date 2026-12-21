# Owned forces and per-body gravity

The normal `PhysicsPlugin` and `Physics2dPlugin` install independently owned force,
torque and gravity contributions for ordinary dynamic rigid bodies. This adds
composition to [body commands](body-controls.md): wind, thrusters and temporary
effects can each own a handle without replacing another producer's force. No new
plugin or authored component is required; types-only plugins do not install it.

```rust
use engine_core::body_influences::{BodyInfluence, update_body_influence,
    cancel_body_influence, body_influences, body_influence_sample};

let source = world.entity_lifetime(effect_id).ok_or("Missing effect owner")?;
let target = world.entity_lifetime(body_id).ok_or("Missing body")?;
let handle = engine_physics::add_body_influence(world, &source, &target,
    BodyInfluence::Force { force: [8.0, 0.0, 0.0], torque: [0.0; 3] })?;
// Retain handle in a registered game resource. Later callbacks may:
update_body_influence::<3>(world, handle,
    BodyInfluence::Force { force: [4.0, 0.0, 0.0], torque: [0.0; 3] })?;
cancel_body_influence::<3>(world, handle)?;
```

Use `engine_physics2d::add_body_influence` and `::<2>` for XY physics. All vectors
are world-space XYZ. XY forces/gravity require Z=0; torque requires X=Y=0. Forces
are newtons, torque is N·m and gravity acceleration is m/s². Sources may be
nonphysical entities, including the target itself. Fixed/kinematic bodies and
character/platform-controlled bodies are excluded. Compute force-at-point torque
explicitly; this primitive does not implement area detection or game policies.
It does not reorient character controllers or change a vehicle/balance controller's
own control policy.

## Composition and timing

Each dimensional ledger admits at most 128 contributions. Every handle is unique
and monotonically increasing within that scene's history. Do not transfer handles
between worlds, runtimes or dimensions. Updates preserve its source, target and
ID. Cancellation immediately frees requested capacity and returns false if the
handle was already removed. No terminal receipts require acknowledgement.

At the next positive dimensional solver step, after reconciliation:

1. Remove contributions with expired source/target incarnations or unsupported
   target authority. Deleting and recreating a UUID never repins old work.
2. Suspend contributions whose source or target is inactive; retain their handles.
3. Start with the legacy `SetForces` binding, then add force/torque contributions
   in increasing handle order. `ClearForces` clears only that legacy base.
4. Select the gravity override with highest `priority: i32`; ties use the oldest
   handle. `BodyInfluence::Gravity { acceleration, priority }` replaces the world
   gravity vector, then multiplies by the target's authored `gravity_scale`.
   With no active override, use current world gravity. Zero/negative scales retain
   their normal meaning. Different masses receive the same gravity acceleration.
5. Stage combined force admission with queued commands and backend bodies before
   publishing either ledger. An unsafe combined free-motion step fails without
   consuming command receipts or publishing a partial influence sample.

Callbacks before `physics.step` / `physics2d.step` affect that tick; callbacks after
it affect the next. Startup, zero-time edits and restoration do not sample or clean
up this ledger. Global pause defers sampling, integration and expiry cleanup.
Cancellation/update while paused changes requests but preserves prior observations.

Constant owned contributions allow normal sleeping. Changing the resolved intent
wakes its active target at the solver boundary, including final gravity removal.
Legacy `SetForces` retains its always-wake behavior. Forces respect axis locks,
inertia and damping; reports describe intent, not guaranteed collision response.
Overrides temporarily replace the backend gravity calculation during integration;
authored gravity scale and empty transient accumulators are restored before saves.

## Inspection, bounds and saves

`body_influences::<D>(world)` exposes requested records with source/target pins.
`body_influence_sample::<D>(world, body_id)` exposes the last positive solver sample:
active contributor IDs, selected gravity ID, summed force/torque including the base,
and effective gravity acceleration. It is historical, not a live entity reference
or a prediction of pending requests. Inactive targets have no new sample. A live
body whose final contribution was removed gets one fallback sample, retired at the
following step unless it still has requested or legacy forces. History is bounded
by 384 sampled targets and 128 sampled contribution IDs.

Each force/torque component is finite and bounded by 100,000; raw gravity by 100.
Dimensional vector rules apply to updates as well as insertion. Combined forces
must fit the existing 1,000 m/s and rad/s free-motion velocity bounds. This check
precedes contacts/joints; it does not predict their solver impulses. A failing
trusted physics callback follows the engine's normal failure/quarantine contract;
fix the inputs and resume from a valid checkpoint. Cancellation itself performs
no arithmetic and cannot fail because forces overflowed.

Saves preserve the requested ledger, ID counter and prior samples, including stale
pins and pending changes. Restore validates bounds, ordering and lifetime history
without executing cleanup, applying forces or resampling gravity. Solver snapshots
remain authoritative for velocities/sleep. Catalog changes require matching native
and Wasm builds; exact checkpoints from older catalog identities do not migrate.

Discover resources `engine.physics.body_influences@1` and
`engine.physics2d.body_influences@1` and their `body_influence_contract` through
`engine schema` or focused discovery. Trusted callbacks declare resource access;
this API does not expand checked callbacks' structural or mutable authority.

## Repeatable verification

```sh
CARGO_BUILD_JOBS=2 cargo test --locked -p engine_runtime --test it -- body_influences::
node crates/engine_runtime/examples/verify_body_influences.mjs test-results/body-influences-NEW
```

The small shared fixture checks force/torque composition, mass, gravity priority,
scale and direction, independent cancellation, activity, pause, sleep/wake,
source/target replacement and exact JSON save continuation. The verifier compares
complete native and Node-Wasm snapshots/checkpoints and writes compressed evidence
and a report to a fresh directory. It uses the shared SDK target and two Cargo jobs;
no new game, private cache, window, GPU or device is created. Tests also reject
malformed saves, capacity overflow and partial publication on unsafe combined force.

[Recorded acceptance](../evidence/body-influences-acceptance.json) pins the tested source and
artifacts; it describes that build, not future revisions.
