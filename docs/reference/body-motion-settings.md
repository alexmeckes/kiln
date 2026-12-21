# Rigid-body motion settings

Add `engine.body_motion3d@1` beside a 3D `engine.rigid_body@1`, or
`engine.body_motion2d@1` beside `engine.rigid_body2d@1`. Their Rust types are
`engine_physics::BodyMotionSettings3d` and
`engine_physics2d::BodyMotionSettings2d`; both use the shared
`engine_core::body_motion_settings::BodyMotionSettings<D>` contract. The normal
physics and types-only plugins register their descriptors and ownership checks.

```json
{
  "linear_damping": 0.5,
  "angular_damping": 1.0,
  "lock_translation": [false, false, false],
  "lock_rotation": [false, false, true],
  "can_sleep": true,
  "ccd_enabled": true
}
```

These are optional components for ordinary **dynamic** bodies. Kinematic bodies,
fixed bodies, character controllers, top-down motors and moving platforms retain
their dedicated movement adapters and reject these components. Absent settings
preserve existing behavior: zero damping, no additional locks, sleeping allowed,
and CCD enabled. An empty object has those same defaults. Existing rigid-body
schemas and the 2D `lock_rotation` field retain their formats and defaults.

## Motion and physical response

Damping coefficients range from 0 to 1,000 per second. Linear damping slows
translation; angular damping slows spin. Zero leaves velocity unchanged by damping.
The pinned solver integrates damping at its own substeps, so a coefficient is not
an exact percentage removed per engine tick. Game callbacks still submit forces
or velocity through [body controls](body-controls.md). This configures solver-owned
motion; ordinary transform-follow damping has its separate contract.

Lock arrays use **world XYZ axes**, including under rotated nonphysical parents.
For XY physics, the Z translation lock and X/Y rotation locks must be false;
only X/Y translation and Z rotation are meaningful. The old 2D `RigidBody2d.lock_rotation` unions with the new Z lock, so a
settings component cannot override an authored legacy rotation lock.

Locks constrain physical force/impulse response. Turning on a lock discards that
axis's existing velocity without teleporting or rebuilding the body. Unlocking
never restores discarded velocity. A queued `SetVelocity` requesting any nonzero
locked component receives `UnsupportedBody` atomically. Direct authored/immediate
velocity edits are projected at reconciliation. Unchanged settings preserve tiny
solver roundoff (up to 1e-5 velocity units) to retain exact no-op history and allow
sleeping; axis locks are subject to floating-point solver precision.

Changing these settings updates the current solver allocation in place. It does
not replace colliders or joints. An effective settings change wakes the body and
resets its stillness timer; an identical edit preserves complete backend bytes.
Removing the component restores defaults, while the legacy 2D lock still applies.
Changes to mass, collider geometry or body kind continue to follow their existing
rebuild rules.

## Sleeping and CCD

`can_sleep: true` uses the pinned solver's default sleep thresholds and dwell time.
`false` wakes a sleeping body and keeps it awake while idle. Sleep policy does not
change scene activation or global pause. Inactive bodies remain disabled; paused
physics does not integrate damping or motion. Explicit settings edits can still
reconcile at zero time. Applying an impulse wakes an eligible sleeping body.

`ccd_enabled: true` retains the existing continuous-collision setting. Setting it
false selects the solver's discrete policy for that body; thin or fast-moving
collisions can be missed. The bounded fixture demonstrates a fast crossing of a
thin kinematic obstacle in both dimensions. This is not a guarantee for arbitrary
speeds, geometry or sensor crossings. Choose discrete behavior explicitly after
checking the game's motion envelope; no automatic distance/importance heuristic
or universal performance improvement is claimed.

## Edits and saves

Author persistent settings through guarded scene/project operations. Trusted
runtime callbacks can `world.insert(body_id, settings)` before `physics.step` /
`physics2d.step`. Accepted zero-time edits reconcile them immediately. Restore
checks the authored component, cached settings, backend damping/locks/CCD and sleep
policy against one another without replaying setters or refreshing sleep timers.
Actual velocities, sleep history and pending body-control commands remain saved
solver/runtime state.

The added registered components change catalog identity. Rebuild native and Wasm
together; older exact checkpoints are not migrated. Existing authored scenes need
no changes.

## Repeatable check

```sh
node crates/engine_runtime/examples/verify_body_motion.mjs test-results/body-motion-proof
cargo test --locked -p engine_runtime --test it -- body_motion::
```

Use a fresh output directory. The verifier uses two build jobs and the shared SDK
cache, requires 12 GiB free and writes compressed native/Wasm traces. It compares
complete snapshots/checkpoints, including independent damping envelopes, blocked
and free axes, pause, settings changes/removal, sleep/wake, activation, preserved
solver handles, CCD on/off crossings and static/continued JSON saves. Rust tests
also reject invalid settings, unsupported body ownership and re-signed forged
settings that disagree with the backend. No new game, GPU/device or performance
claim is made. [Acceptance evidence](../evidence/body-motion-settings-acceptance.json) records
the checked sources, binaries and storage cleanup.
