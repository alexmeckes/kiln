# Kinematic movement commands

`PhysicsPlugin` and `Physics2dPlugin` install a shared, bounded queue for ordinary
kinematic bodies. Use it for prescribed doors, obstacles and machinery. Existing
character and marked platform adapters retain exclusive authority; this API does
not replace their sweep, support or carry policies.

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
- `Teleport { pose }` changes the world pose before integration and clears velocity.
  It does not generate velocity from the displacement or sweep the path. Contacts
  at the destination can still push overlapping bodies.
- Both commands preserve scale and collider allocation. XY positions require Z=0
  and rotations require X=Y=0; the body's existing visual depth is preserved.
  Rotations are normalized XYZW world quaternions. Target rotation uses the solver's
  shortest angular displacement; it cannot encode extra revolutions.
- Motion is prescribed, not collision-resolving: obstacles do not stop a target.
  There is no new swept character motor, rotational sweep guarantee or automatic
  rider carry. Existing CCD/contact behavior still applies.

Ordinary 2D kinematics keep their velocity-driven behavior until a command takes
control; ordinary 3D transform-driven kinematics also remain supported. A command
wins over velocity/transform edits made before the same solver boundary. Afterward
ordinary explicit edits can take over again. Character controllers, top-down motors,
marked platforms, dynamic and fixed bodies reject submission. Authority is checked
again at application. XY rotation-locked bodies reject a changed target rotation.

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
Derived linear and angular velocity components must be finite within ±1,000.
Unrepresentable local translation after parent conversion is rejected before motion.

When several valid active commands address one body in a boundary, the last valid
command wins. Earlier accepted commands receive `Superseded` without intermediate
movement. A later rejected command does not discard the earlier valid target.
All targets are evaluated against the reconciled boundary pose.

`Applied` contains `KinematicMotion`: actual solver endpoint plus linear and angular
velocity during that step. `body_motion` reads the post-command holding velocity,
which is zero. Receipts are historical observations; later movement or destruction
does not rewrite them. Other terminal outcomes are `Cancelled`, `TargetExpired`,
`UnsupportedBody`, `VelocityOutOfRange`, `PoseOutOfRange` and `Superseded`.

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
Native and Wasm must be rebuilt together after this catalog change.

```sh
cargo test --locked -p engine_runtime --test kinematic_commands
node crates/engine_runtime/examples/verify_kinematic_commands.mjs test-results/kinematic-proof
```

The small pusher/crate fixture compares complete native-dev and release Node-Wasm
snapshots/checkpoints. It exercises pushing, teleport, holding, rotation, pause,
inactivity, cancellation, supersession, rejection, replacement and saved continuation.
The verifier reuses the repository cache, requires 12 GiB free and creates a fresh
evidence directory. It creates no game and makes no browser, GPU or performance claim.

[Acceptance evidence](kinematic-commands-acceptance.json) records the checked
sources, artifacts, test counts and bounded storage cleanup.
