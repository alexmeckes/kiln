# Kinematic movement commands

`PhysicsPlugin` and `Physics2dPlugin` install a shared, bounded queue for ordinary
kinematic bodies. Use it for prescribed doors, obstacles and machinery. Existing
character adapters retain exclusive authority. Explicit marked-platform moves and
recovery use the same queue through their documented authority checks; ordinary
commands do not replace platform support or carry policies.

```rust
use engine_core::kinematic_commands::{KinematicCommand, KinematicPose};

// Trusted game system, ordered before physics.step (physics2d.step for XY).
let target = world.entity_lifetime(body_id).ok_or("Missing body")?;
let ticket = engine_physics::queue_kinematic_command(world, &target,
    KinematicCommand::MoveTo {
        pose: KinematicPose {
            translation: [2.0, 1.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        },
    })?;
```

Use `engine_physics2d::queue_kinematic_command` for XY. Shared receipt,
cancellation and acknowledgement functions use `::<2>` or `::<3>`:
`kinematic_command_record`, `cancel_kinematic_command`,
`acknowledge_kinematic_command`. Save tickets in a registered game resource.
These are trusted Rust APIs; they do not grant a checked callback additional access.
Types-only plugins do not install the queue.

## Movement and authority

- `MoveTo { pose }` reaches the requested world pose at the end of the next
  positive solver step. The solver derives travel velocity, which can push dynamic
  bodies. The body holds with zero velocity after this one step. Submit successive
  targets for a longer path; durations, easing and navigation remain producer policy.
- `MoveAndCollide { displacement, margin }` sweeps the admitted collider at its
  current orientation, stops before the first blocking contact and holds. Displacement
  is world-space; `margin` is a backoff distance along the path, in meters (0..1).
  Use `0.001` as a starting value. It does not slide, bounce or recover penetration.
- `MoveAndSlide { displacement, margin, max_slides }` resolves bounded fixed-orientation
  sliding and applies its endpoint. The complete geometric plan is retained in
  `KinematicMotion.slide`; inspect its status even when the command is `Applied`.
  See [shared slide tests](slide-tests.md) for limits and solver-path semantics.
- `MoveAndRotate { request }` collision-checks bounded signed-turn segments and executes
  them through at most 32 solver slices, preserving full winding. See [rotation moves](rotation-moves.md)
  for pivot approximation, global budgets, receipts and sampled-blocker limits.
- `MovePlatform { request }` is the explicit marked-platform bridge. See
  [platform moves](platform-moves.md) for bounded centered turns, resolved carry and swept pushes.
- `Teleport { pose }` changes the world pose before integration and clears velocity.
  It does not generate velocity from the displacement or sweep the path. Contacts
  at the destination can still push overlapping bodies.
- All commands preserve scale and collider allocation. XY positions/displacements require Z=0
  and rotations require X=Y=0; the body's existing visual depth is preserved.
  Absolute pose rotations are normalized XYZW world quaternions. Target rotation uses the solver's
  shortest angular displacement; it cannot encode extra revolutions. `MoveAndRotate`
  instead retains an explicit signed turn and checks each short solver segment.
- `MoveTo` remains prescribed: obstacles do not stop it. `MoveAndCollide` supplies
  translation-only stopping; it does not sweep rotation or add automatic rider
  carry. Existing CCD/contact behavior still applies.

Ordinary 2D kinematics keep their velocity-driven behavior until a command takes
control; ordinary 3D transform-driven kinematics also remain supported. A command
wins over velocity/transform edits made before the same solver boundary. Afterward
ordinary explicit edits can take over again. Character controllers, top-down motors,
marked platforms, dynamic and fixed bodies reject ordinary command submission.
`MovePlatform` instead requires explicit marked-platform authority and resting authored velocity. Authority is checked
again at application. XY rotation-locked bodies reject a changed target rotation.

For read-only prediction from a hypothetical pose, use [body motion tests](motion-tests.md).
They share the sweep calculation without queuing or executing movement.

For coordinated execution of multiple movers, use [kinematic batches](kinematic-batches.md).
Pending batch members reject individual commands until the batch completes or is cancelled.

For read-only prediction of two explicitly moving bodies, use [relative-motion queries](relative-motion.md).
They report pair impact geometry without changing this API's stationary-blocker
sampling or applying a collision response.

## Collision-aware translation

```rust
use engine_core::kinematic_commands::{KinematicCommand, kinematic_command_record};

let ticket = engine_physics::queue_kinematic_command(world, &target,
    KinematicCommand::MoveAndCollide {
        displacement: [0.2, 0.0, 0.0],
        margin: 0.001,
    })?;
// In a later callback, after physics:
if let Some(sweep) = kinematic_command_record::<3>(world, ticket)
    .and_then(|r| r.motion.as_ref())
    .and_then(|m| m.sweep.as_ref())
{
    // sweep.travel and sweep.remainder are world-space displacement.
    // sweep.hit contains collider incarnation, outward normal, world contact
    // point, geometric impact fraction and initial-overlap status.
}
```

The moving body must have a nonsensor collider. The sweep uses the backend's
admitted convex geometry, including composed scale, rotation and compound-child
transforms; it does not replace shapes with AABBs. AABBs only reject distant pairs.
It skips itself, disabled bodies, sensors, mutually excluded collision groups and
active pair exceptions. One-way platform policy stays in character motors; this
operation sees their geometric solids. Fixed, dynamic and kinematic blockers are
sampled geometrically. Equal impact fractions choose stable entity UUID order,
then mover compound-child order.

Blockers are sampled at their reconciled current poses **before queued commands
are published**. Reconciled teleports are visible even when cached collider poses
have not caught up. Every command in that boundary observes the same geometry;
queued movement/teleports of other bodies are not predictions or reservations.
This does not prevent later collisions from moving blockers, or crossings between
two simultaneously moving bodies. Relative-motion and rotational sweeps remain
outside this contract.

Initial penetration stops with zero travel, including when requesting motion out
of the overlap. There is no hidden depenetration. [Recovery tests](recovery-tests.md) can suggest
an explicit correction without applying it. Mere touching permits tangential
or separating movement; motion into the contact stops at zero. A zero displacement
can still report an initial contact. Compound obstacles retain their concave gaps,
including a wall attached to a floor the mover is touching.

`KinematicMotion.sweep` exists only for an applied `MoveAndCollide`. It contains the
sampled start, actual endpoint-derived travel, and requested displacement minus
that travel. Small floating-point remainders are possible even without a hit.
The hit's fraction is the geometric impact along the original request, before
margin backoff; its point lies on the sampled blocker. A retained hit is historical
provenance, not a live reference. Recheck its incarnation before acting on a current
entity; destruction/replacement does not rewrite the record or repin it on restore.

## Ordering, bounds and receipts

Commands apply after dimensional reconciliation and before integration. Submission
before physics can affect that tick; submission after physics waits until the next.
Startup, zero-time edits and restore never consume a command. Global pause and
inactive targets defer pending work. A target is captured as UUID plus incarnation;
destruction/recreation cannot redirect old commands.

At most 128 pending commands plus retained receipts are allowed per dimension.
IDs increase monotonically within that scene history. Numeric or capacity admission
failure does not mutate the queue. World position components are bounded to ±100,000;
quaternions must be finite and unit length within 0.0001 squared-norm tolerance.
Displacement components are finite within ±100,000 (Z=0 in XY). Derived linear
and angular velocity components must be finite within ±1,000. For sweeps, the
complete requested motion is checked before clipping; a nearby wall cannot hide
an excessive velocity request.
Unrepresentable local translation after parent conversion is rejected before motion.

When several valid active commands address one body in a boundary, the last valid
command wins. Earlier accepted commands receive `Superseded` without intermediate
movement. A later rejected command does not discard the earlier valid target.
All targets are evaluated against the reconciled boundary pose.

`Applied` contains `KinematicMotion`: actual solver endpoint plus linear and angular
velocity during that step. `body_motion` reads the post-command holding velocity,
which is zero. Receipts are historical observations; later movement or destruction
does not rewrite them. Other terminal outcomes are `Cancelled`, `TargetExpired`,
`UnsupportedBody`, `VelocityOutOfRange`, `PoseOutOfRange`, `QueryFailed` and
`Superseded`. Unsupported or nonconvergent narrow-phase queries reject without
moving the body or discarding an earlier valid command.

Cancellation is immediate and only affects pending tickets. Repeated cancellation
of a terminal ticket returns false; it cannot undo a completed move. Acknowledge
terminal tickets to release capacity; pending tickets cannot be acknowledged.
Tickets do not transfer between runtimes or dimensions.

## Saves and verification

The registered resources are `engine.physics.kinematic_commands@1` and
`engine.physics2d.kinematic_commands@1`. Pending commands, serials, terminal outcomes,
incarnation pins and sampled motion survive exact checkpoints. Restore validates
history without consuming work, refreshing targets or moving bodies. The temporary
2D position-based solver mode never escapes the step: the adapter restores the
legacy body type and clears travel velocity before component publication/saves.
Sweep receipts additionally retain hit incarnation and sampled geometry. Restore
checks vector bounds, endpoint/travel/remainder consistency and historical hit pins
without querying current obstacles. Native and Wasm must be rebuilt together after
this catalog change. Slide receipts also validate their retained segment decisions
and all historical hits without resampling current geometry.

```sh
cargo test --locked -p engine_runtime --test it -- kinematic_commands:: kinematic_sweeps::
node crates/engine_runtime/examples/verify_kinematic_commands.mjs test-results/kinematic-proof
node crates/engine_runtime/examples/verify_kinematic_sweeps.mjs test-results/sweep-proof
```

The small pusher/crate fixture compares complete native-dev and release Node-Wasm
snapshots/checkpoints. It exercises pushing, teleport, holding, rotation, pause,
inactivity, cancellation, supersession, rejection, replacement and saved continuation.
The verifier reuses the repository cache, requires 12 GiB free and creates a fresh
evidence directory. It creates no game and makes no browser, GPU or performance claim.

[Acceptance evidence](../evidence/kinematic-commands-acceptance.json) records the checked
sources, artifacts, test counts and bounded storage cleanup.

The sweep fixture adds thin-wall crossings, corners, initial overlap and touching
escape, real compound geometry/gaps, composed parent scale, filtering, edited
blockers, historical hits, cancellation, pause and saved continuation.
The [sweep acceptance record](../evidence/kinematic-sweeps-acceptance.json) also reruns the
original kinematic native/Wasm fixture against the extended command contract.

For two explicit paths that also rotate, use [rotation-aware sweeps](rotation-sweeps.md).
They are a separate read-only pair query with conservative proximity/touch handling
and explicit work limits; they do not change this API's movement semantics.

## Contact reversal and explicit recovery

[Contact-aware movement](contact-motion.md) defines certified separating contact for
turns, platforms and coordinated batches. `KinematicCommand::Recover` explicitly
resolves the current boundary's overlap through the bounded recovery query. Only
a satisfied correction publishes, as zero-velocity placement. Unresolved attempts
retain a `RecoveryUnresolved` receipt without movement; no normal move recovers
implicitly. Controllers/dynamic bodies and pending batch members remain excluded.
