# Collision-aware kinematic rotation

`KinematicCommand::MoveAndRotate { request: RotationMove }` executes a bounded
translation plus signed turn for ordinary 2D/3D kinematics. It shares the existing
[command queue](kinematic-commands.md), incarnation ownership, cancellation,
supersession, pause and acknowledgement rules. It is a trusted Rust API.

```rust
use engine_core::{kinematic_commands::KinematicCommand, rotation_move::RotationMove};
let target = world.entity_lifetime(door_id).ok_or("Missing door")?;
let ticket = engine_physics::queue_kinematic_command(world, &target,
    KinematicCommand::MoveAndRotate {
        request: RotationMove {
            displacement: [0.0; 3],
            pivot: [-1.0, 0.0, 0.0],
            axis: [0.0, 1.0, 0.0],
            angle: std::f32::consts::FRAC_PI_2,
            max_pair_tests: 16384,
            max_samples: 16384,
        },
    })?;
```

Use `engine_physics2d::queue_kinematic_command` for XY, with a +Z or -Z axis and
zero pivot/displacement Z. Rotation locks still apply. Turns are limited to one
revolution in either direction, and pivots and sampled COM radii to 1000 meters. Pivot coordinates are
body-local physical meters **after admitted scale**, and the axis is a fixed world
unit vector. Displacement translates the pivot. Signed turns retain their winding,
including a full revolution; they are never inferred from endpoint quaternions.

## Path and solver execution

The next positive solver boundary captures the reconciled body pose, admitted
collider geometry and center of mass. The requested pivot path is divided into
**1..32 equal segments**, with each turn at most pi/16 radians. Each segment follows
the solver's linear center-of-mass translation and signed short rotation. With an
off-center hinge this is a piecewise approximation of the ideal continuous pivot
arc. The retained segment paths specify the actual geometric plan.

The shared slice count includes pending [batch](kinematic-batches.md) angles and
is the largest eligible pending individual turn or pending batch angle divided by pi/16,
rounded up and clamped to 1..32. Small turns and pure translation need only one
slice when no larger turn is pending. Failed or superseded requests can
conservatively increase the count; they never authorize movement.

Every segment is checked using [rotation-aware sweeps](rotation-sweeps.md) against
all admitted, enabled, nonsensor blockers allowed by mutual groups and pair
exceptions. Convex and compound shapes retain their child geometry and gaps.
Nonconvex source or unfiltered blocker geometry rejects the command. Blockers
are stationary samples taken before queued targets publish; use [kinematic batches](kinematic-batches.md)
when multiple prescribed movers need coordinated execution. Other queued motion
and subsequent dynamic movement are not predicted or reserved.

A hit truncates the segment and holds for the remaining slices. Strict initial penetration stops immediately. Nonpenetrating contact within the query's
**0.0001 m tolerance** uses [certified separation](contact-motion.md), allowing
bounded movement away or along a surface without skipping later re-entry.
There is no implicit recovery, sliding, rider carry or
crush policy. A proximity hit is conservative, not an exact mathematical impact.

The complete plan, local transforms and every segment's velocity limits are
checked **before movement publication**. Pair and contact-sample budgets are
global across all visited segments and blockers, each 1..65,536. Unsupported
geometry, exhausted work or numerical failure yields `QueryFailed` with no command
motion. No partial prefix is applied after a planning error.

An admitted turn subdivides that dimension's solver tick into the selected number
of equal time slices.
Other position-based kinematics retain their original full-tick COM trajectories;
velocity-based and dynamic bodies integrate through the same elapsed time.
Game callbacks, command completion and collision/sensor event comparison still
occur once per fixed tick. Joint peak loads accumulate across the slices.
Intermediate contacts are not new gameplay events. When no turn or batch is admitted, the
existing single-step solver path is unchanged. Subdivision increases solver cost
and can change dynamic contact resolution; this is an explicit opt-in primitive,
not a throughput optimization or a continuous dynamic-body guarantee.

For marked box supports, [platform moves](platform-moves.md) provide a separate
centered, short-turn command with resolved character carry and push. Ordinary
`MoveAndRotate` retains its exclusive ordinary-body authority.

## Receipts and saves

An applied receipt's `motion.rotation` contains `RotationMoveResult`:

- Original request, source lifetime and starting pose, plus sampled local COM.
- Ordered `segments`, including the last segment's executed fraction.
- The winning pair's complete historical `RotationSweepResult` and child IDs.
- Aggregate pair/contact work, including tested pairs that did not win.

`completed_fraction()`, `completed_angle()` and `remaining_angle()` retain signed
angular progress. Remaining pivot translation is `request.displacement *
(1 - completed_fraction())`; an off-center body's origin travel also includes
rotation and the piecewise approximation. `motion.end` is the solved final pose.
`motion.linear` and `motion.angular` describe the **last solver slice**, so a turn
that stops early reports zero velocity after holding. The body holds with zero
velocity after completion, as with other kinematic commands.

Pending commands and complete receipts survive pause and checkpoint restoration.
A tick is atomic to gameplay: saves cannot capture a solver slice in flight.
Restore validates segment continuity, budgets, request/receipt agreement and
historical incarnations without rerunning collision queries. Destroying or
replacing a blocker does not rewrite an old hit; replacing the commanded body
expires pending work. No new save subsystem or automatic resume operation exists.

## Verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_runtime --test it --locked -- rotation_move::
node crates/engine_runtime/examples/verify_rotation_move.mjs NEW_OUTPUT_DIRECTORY
```

The existing body-query fixture checks blocked doors, signed full turns, off-center
hinges, translation plus rotation, compound gaps, offset compound centers,
initial overlap, filtering, budgets, pause/reactivation, cancellation, supersession,
replacement and saved continuation. Native tests also reject forged receipts and
check coexistence with another kinematic target. The helper compares complete
native-dev and release Node-Wasm snapshots/checkpoints; it does not establish GPU,
browser input, device or performance behavior. It uses the shared SDK cache and a
fresh evidence directory, without creating a game.

[Recorded acceptance](../evidence/rotation-moves-acceptance.json) pins the verified sources,
checks and artifact hashes; it does not certify later edits.
