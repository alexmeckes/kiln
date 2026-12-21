# Rigid-body forces and impulses

`PhysicsPlugin` and `Physics2dPlugin` install the same bounded command contract
for ordinary dynamic rigid bodies. Use `engine_physics::queue_body_command` for
3D or `engine_physics2d::queue_body_command` for XY physics. No additional plugin
or authored component is needed. Types-only plugins do not install the queue.

```rust
use engine_core::body_controls::{BodyCommand, body_command_record,
    acknowledge_body_command};

// In a trusted game callback ordered before physics.step:
let target = world.entity_lifetime(body_id).ok_or("Missing body")?;
let ticket = engine_physics::queue_body_command(world, &target,
    BodyCommand::Impulse { impulse: [2.0, 0.0, 0.0], point: None })?;
// Store ticket in a registered game resource. In a later callback:
if let Some(record) = body_command_record::<3>(world, ticket) {
    if let Some(outcome) = record.outcome {
        // Handle Applied or a terminal rejection, then release receipt capacity.
        acknowledge_body_command::<3>(world, ticket)?;
    }
}
```

These snippets represent separate producer and receipt-reader callbacks. Use
`::<2>` for shared XY inspectors, cancellation and acknowledgement. The dimensional
physics crate exposes `body_motion(world, body_id)` for reconciled linear velocity,
angular velocity, sleeping state and target incarnation. It does not predict queued
commands. Physical velocities live in the solver; do not move dynamic bodies by
writing transforms or using a character motor at the same time.

## Choose a physics API

The shared physics APIs cover distinct parts of body state in either dimension.
Choose by intent and body authority; each API owns a different part of state.

| Intent | API or component | Important distinction |
| --- | --- | --- |
| Inspect overlaps and suggest separation | [Recovery tests](recovery-tests.md) | Read-only bounded correction and contacts; application is explicit and unresolved outcomes remain visible. |
| Predict a body collider path without moving | [Motion tests](motion-tests.md) | Explicit hypothetical world pose; reads admitted geometry without stepping. |
| Move or teleport an ordinary kinematic body | [Kinematic commands](kinematic-commands.md) | Targets prescribe motion; `MoveAndCollide` stops at a sampled blocker; teleport has no travel velocity. All hold afterward. |
| Apply one impulse, set velocity or wake a body | `queue_body_command` | A saved ticket reports whether the solver accepted the request; acknowledge terminal receipts. |
| Replace one persistent force/torque base | `SetForces` / `ClearForces` | Setters replace the base; repeated calls do not accumulate it. |
| Combine forces from several producers or override gravity | [Owned influences](body-influences.md) | Independently pinned contributions add to the base; `ClearForces` does not cancel them. |
| Set surface friction, bounce or their combination rules | [Physics materials](physics-materials.md) | Optional collider-wide overrides preserve existing defaults; material-only edits update in place. |
| Select center of mass or rotational inertia | [Mass properties](body-mass-properties.md) | Optional authored values use body-local physical units; total mass remains on the rigid body. |
| Set damping, axis locks, sleep policy or CCD | [Motion settings](body-motion-settings.md) | Locks constrain solver response; incompatible `SetVelocity` requests reject atomically. |
| Exclude a specific body pair from collisions | [Collision exceptions](collision-exceptions.md) | Pair policy has incarnation ownership and explicit cancellation. |
| Observe solved contacts and impulses | [Contact observations](physics-contacts.md) | Completed frames and notices are observations, not force commands. |

Character controllers and platforms use their dedicated movement adapters;
these dynamic-body APIs do not grant competing transform authority. See
[2D physics](physics2d.md) and [3D capsule/root-motion bridge](character-root-motion.md).

## Timing and units

Commands run in submission order after body/collider reconciliation inside the
next `physics.step` or `physics2d.step`, before solver integration. A callback
ordered before that system can affect the upcoming step in the same tick. A
callback after it waits for the next step. Startup, zero-time edits and restoration
never consume commands. Global pause defers them; inactive targets retain pending
commands and persistent forces without applying either. Each dimensional queue
is independent. The existing immediate 2D `set_velocity`, `apply_impulse` and
`apply_impulse_at_point` helpers retain their behavior; this queued API is the
common 2D/3D contract.

All vectors are world-space `[f32; 3]`. XY linear vectors and application points
require Z=0 even if the entity has a visual depth; XY angular vectors require
X=Y=0 and use Z for signed rotation. No implicit local-to-world conversion occurs.

| Command | Meaning |
| --- | --- |
| `Impulse { impulse, point: None }` | One center-of-mass impulse in kg·m/s. Velocity change depends on actual mass. |
| `Impulse { impulse, point: Some(world_point) }` | One impulse at a world position in meters; lever arm and actual inertia determine spin. |
| `AngularImpulse { impulse }` | One angular impulse in kg·m²/s. |
| `SetVelocity { linear, angular }` | Replace velocities in m/s and rad/s. |
| `SetForces { force, torque }` | Replace persistent center force in newtons and torque in N·m. Repeated setters do not accumulate bindings. |
| `ClearForces` | Remove the persistent binding without changing existing velocity. |
| `Wake` | Explicitly wake a sleeping dynamic body. |

Impulses, velocity changes and nonzero persistent forces wake bodies. Setting all
force/torque components to zero is equivalent to clearing. Several queued setters
may succeed in one boundary; the last binding is integrated on that step. Setting
and then clearing in the same boundary applies no persistent force. Rotation locks
still constrain torque/impulses; XY `SetVelocity` with nonzero angular velocity on
a rotation-locked body is rejected atomically.

Fixed bodies, kinematic bodies, character controllers, top-down motors and
platform-controlled bodies are excluded. Ordinary kinematics use
[kinematic commands](kinematic-commands.md); controlled bodies use their dedicated
movement adapters.
An `Applied` receipt means the intent reached the solver, not that collisions,
joints or locks permitted its requested motion. No automatic damage, recoil,
thrust policy or continuous force-at-point tracking is added; games can explicitly
compute a force and torque for their chosen point.

## Lifetimes, cancellation and bounds

Submission requires the current `EntityLifetime` (UUID plus incarnation). Deleting
and recreating a UUID cannot redirect old commands or forces. At the next gameplay
step, expired pending targets receive `TargetExpired`; bodies whose authority has
changed receive `UnsupportedBody`. Corresponding persistent bindings are removed.
Zero-time edits can retain this historical state until that step.

`cancel_body_command::<D>` turns a pending ticket into `Cancelled` immediately;
repeating cancellation of a completed ticket returns false. It does not undo an
applied impulse or force setter. Queue `ClearForces` to stop an applied force.
Receipts remain until `acknowledge_body_command::<D>`; pending tickets cannot be
acknowledged. IDs are scene-local monotonic values and never recycle within that
history. Do not transfer tickets between runtimes or dimensions.

Each dimension allows 128 total pending commands plus retained receipts and 128
force bindings. Pending force setters reserve target slots conservatively,
including zero setters. Queue admission is atomic on capacity/numeric failure.
All vector components must be finite. Command impulse, force, torque and point
components are bounded to ±100,000; requested and resulting velocity components
to ±1,000. An impulse/velocity or new force that exceeds the immediate free-motion
bound receives `VelocityOutOfRange` without partly changing the body. An existing
persistent force that would exceed this bound on a later step causes the ordinary
system failure/quarantine path; clear or reduce it before reaching the limit.
These checks do not predict contact, joint or gravity effects; ordinary physics
validation still applies to solver output.

## Saves and verification

Queues, receipts, serials and persistent bindings are registered checkpoint state
under `engine.physics.body_controls@1` / `engine.physics2d.body_controls@1`.
Restoration validates bounded structure and historical lifetimes without executing
commands or refreshing pins. Complete solver checkpoints retain actual motion and
sleep state. Persistent forces are applied once per positive-time step; temporary
Rapier force accumulators are cleared immediately after integration so restoring a
save cannot double the next force. The new registered resources change catalog/save
identity; rebuild native and Wasm together. There is no migration of older exact
checkpoints.

Run the small shared fixture, using the root build cache and a fresh output path:

```sh
node crates/engine_runtime/examples/verify_body_controls.mjs test-results/body-controls-proof
cargo test --locked -p engine_core --test body_controls
cargo test --locked -p engine_runtime --test it -- body_controls::
```

The verifier compares complete native-dev and release Node-Wasm snapshots and
checkpoints. It checks mass/inertia oracles, force integration/replacement/clear,
pause, activation, cancellation, destruction/recreation, velocity rejection,
sleep/wake and saved continuation. It creates no game or private Cargo cache and
requires at least 12 GiB free. This is CPU/runtime parity evidence; it does not
claim device input, rendered pixels or performance measurements.

[Acceptance evidence](../evidence/body-controls-acceptance.json) records the checked source,
binaries, test counts and build/storage limits.
