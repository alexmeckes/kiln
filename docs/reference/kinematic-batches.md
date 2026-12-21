# Coordinated kinematic motion batches

Use `queue_kinematic_batch` for **2..16 ordinary kinematic bodies whose planned
paths must be checked together**. Both physics plugins install the queue. The
policy is deliberately explicit: stop every member at the earliest impact of any
member with another member or an external sampled obstacle.

```rust
use engine_core::kinematic_batches::{KinematicBatch, KinematicBatchMember};
let members = [(left_door, [1.0, 0.0, 0.0]), (right_door, [-1.0, 0.0, 0.0])]
    .into_iter()
    .map(|(id, displacement)| Ok(KinematicBatchMember {
        target: world.entity_lifetime(id).ok_or("Missing door")?,
        displacement,
        pivot: [0.0; 3],
        axis: [0.0, 0.0, 1.0],
        angle: 0.0,
    }))
    .collect::<Result<Vec<_>, String>>()?;
let ticket = engine_physics::queue_kinematic_batch(world, KinematicBatch {
    members, max_pair_tests: 16384, max_samples: 16384,
})?;
```

Use `engine_physics2d::queue_kinematic_batch` for XY. Submit from a trusted Rust
system before `physics.step` / `physics2d.step`; this API does not grant checked
callbacks new capabilities. Discover the `kinematic_batch_contract` on
`engine.physics.kinematic_batches@1` or `engine.physics2d.kinematic_batches@1`.
Types-only plugins do not install it.

## Admission and lifetime

Members pin entity incarnations, not labels or recycled UUIDs. Submission sorts
members by UUID; duplicate targets reject. Pending batches reserve their members
against other pending batches and individual kinematic commands. Conflict rejection
works in both directions and leaves tickets/queues unchanged. Completed receipts
release reservations, but still consume retained capacity until acknowledged.

The queue holds at most **16 batches**, **16 members per batch** and **128 retained
members total**. Pair tests and contact samples each have a **1..65,536 global
budget per batch**, shared across all members, segments and obstacles. Exhaustion
rejects the complete batch; a partial earliest-hit search is never successful.

Only ordinary kinematics with admitted solid convex/compound colliders qualify.
Character controllers, top-down motors and marked platforms retain exclusive
movement authority. Authority is rechecked at execution. If one incarnation expires,
the whole batch receives `TargetExpired`; if one body becomes unsupported, all
members reject. An inactive member defers the entire batch. Global pause preserves
pending work until a positive gameplay solver boundary.

## Paths and collision policy

Each member supplies a world displacement, scaled body-local pivot, fixed world
unit axis and signed angle. The [rotation-move bounds](rotation-moves.md) apply:
turns up to one revolution, pivot/COM radii up to 1000 meters, XY planar restrictions
and existing pose/velocity limits. A zero angle is a translating batch member.

Planning captures all member poses and centers of mass from the same reconciled
snapshot. All batches and individual turns share **1..32 solver slices** chosen
from the largest pending signed angle. A member follows the retained piecewise
linear COM path and short signed turns; off-center hinges approximate the ideal
pivot arc. Every member pair is swept with **both paths moving**, once per slice.
External obstacles retain their sampled stationary poses. Mutual groups, activity,
sensors and pair exceptions use the existing symmetric filtering rules.

The earliest complete pair observation determines a shared fraction for the slice.
Every member executes that fraction, then holds for the rest of the tick. Ties use
stable member UUID, obstacle UUID and convex-child order. Strict initial overlap
stops immediately. Nonpenetrating contact/proximity within **0.0001 m** uses
[certified separation](contact-motion.md), including touching members moving apart
or together along a surface.
There is no implicit recovery, sliding, priority winner, rider carry or crush policy.

All pair queries and every member's local-transform/velocity checks finish before
any batch body publishes movement. Unsupported geometry, exhausted work or numerical
failure yields `QueryFailed`; invalid endpoints or velocity retain their specific
outcomes. Unrelated position-based kinematics preserve their full-tick trajectories;
callbacks/events still run once and joint peak loads accumulate across slices.

The coordination guarantee applies **within one explicit batch**. Other batches,
individual commands, controllers and dynamic bodies are external stationary samples
during planning; their later movement is not predicted. Put interacting prescribed
movers in the same batch. This is not a general continuous dynamic-body solver.
Subdivision can change dynamic contact resolution and increase solver cost.

## Receipts, cancellation and saves

Use the shared functions with `::<2>` or `::<3>`:

- `kinematic_batch_record(world, ticket)` reads pending status or the terminal result.
- `cancel_kinematic_batch(world, ticket)` cancels the whole pending batch; it returns
  false for a terminal ticket and never undoes completed movement.
- `acknowledge_kinematic_batch(world, ticket)` removes a terminal receipt. Pending
  acknowledgement rejects; ticket IDs never recycle.

`KinematicBatchResult` retains the common schedule, each member's starting path,
COM and executed segments, solved endpoint and final-slice velocities, the winning
pair observation and aggregate work. `completed_fraction()` describes common
progress. A member holding after an early stop has zero final-slice velocity.

Pending requests and historical results survive saves. Restore validates membership,
reservations, segment continuity, common fractions, budgets, endpoints and historical
incarnation pins without querying live geometry or executing pending movement.
Replacing a hit obstacle does not rewrite an old observation. Saves cannot capture
a batch halfway through a solver tick.

## Repeatable verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_runtime --test it --locked -- kinematic_batches::
node crates/engine_runtime/examples/verify_kinematic_batches.mjs NEW_OUTPUT_DIRECTORY
```

The existing body-query fixture covers head-on/perpendicular fast crossings,
intersecting rotating doors, translation plus rotation, three members, compound
gaps, external blockers, full turns, work exhaustion, pause, activation,
cancellation, incarnation replacement and exact save continuation. Rust tests add
conflicting submission/restore, forged histories, atomic endpoint rejection and
coexistence with an unrelated target. The verifier compares complete native-dev
and release Node-Wasm snapshots/checkpoints using the shared SDK cache. It creates
no game and makes no GPU, browser-input, device or performance claim.

[Recorded acceptance](../evidence/kinematic-batches-acceptance.json) pins source and artifact
hashes for the completed check; it does not certify later edits.
