# Shared sweep-and-slide

`engine_physics::test_slide` and `engine_physics2d::test_slide` plan bounded,
fixed-orientation movement for admitted convex or compound body colliders. They
share `engine_core::slide_test::{SlideTest, SlideTestResult}` and return ordered
sweep observations without moving bodies or changing snapshots/checkpoints.

```rust
use engine_core::{kinematic_commands::KinematicPose, slide_test::SlideTest};

let target = world.entity_lifetime(body_id).ok_or("Missing body")?;
let result = engine_physics::test_slide(world, &target, &SlideTest {
    from: KinematicPose {
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
    },
    displacement: [4.0, 3.0, 0.0],
    margin: 0.001,
    max_slides: 8,
})?;
// Inspect result.end, result.status, and result.segments before choosing movement.
```

Existing capsule/platformer and top-down circle motors retain their movement,
gravity, floor, step, snap and carry policies. This general primitive supplies
geometric sliding for custom movement; it does not infer character policy.

For two explicitly moving bodies, use [relative-motion queries](relative-motion.md).
They report pair impact geometry without changing this API's stationary-blocker
sampling or applying a collision response.

## Geometry and resolution

Each segment calls the same admitted-geometry [motion test](motion-tests.md).
Source scale, compound offsets, masks, exceptions, activation and incarnation
checks are preserved. Fixed, dynamic and controller bodies may be queried without
gaining movement authority. Blockers are stationary samples of the most recently
reconciled physics state; queued moves and live unreconciled edits are not predicted.

The resolver moves to the backed-off impact position, then projects the remaining
displacement against every retained blocking plane. It enumerates plane and pair
intersections in stable order to preserve wall/crease motion and stop in closed
corners. Planes remain retained for the whole query: this is conservative sliding,
not a search around obstacle edges. Sweep tie-breaking follows the motion test's
stable blocker UUID and source-child order. Each hit fraction is local to its
segment, not a fraction of the original path.

Touching permits tangential or separating travel. At zero-time hits, a zero-distance
[recovery query](recovery-tests.md) distinguishes strict penetration from touching.
This only samples contacts; it never applies a correction. Initial penetration
stops immediately, including requests to move out. Recovery remains a separate,
explicit operation. Contact overflow or unsupported/nonconvergent geometry returns
an error, never a partial successful query.

## Results and bounds

- `travel` is final endpoint minus the original origin. `remainder` is original
  displacement minus travel, including blocked components and numerical rounding.
- `remaining` is the projected displacement still unconsumed when work stopped.
  A blocked X component can remain in `remainder` even after `remaining` reaches zero.
- `segments` retains each complete motion observation and its sampled penetration
  flag. Contacts pin historical incarnations; destruction/replacement never repins them.
- `max_slides` is 1..16 **sweep samples**, including the final unobstructed segment.
  A value of 1 can stop at the first wall with `iteration_limit` before sliding.
- `margin` is 0..1 meters of per-segment travel backoff, not shape inflation or
  guaranteed geometric clearance. Position, dimensional rotation and displacement
  bounds follow motion tests. Every generated segment is validated too.
- Projected residuals at or below 0.00001 meters are blocked. Contact-plane feasibility
  uses that same tolerance. Sweep observations remain authoritative for subsequent
  segments; numerical failure to progress is explicit. Floating-point endpoint rounding
  can leave a small `remainder` even on a complete unobstructed segment.

| Status | Meaning |
| --- | --- |
| `complete` | The final segment had no blocking hit and representable movement completed, or zero motion was clear. |
| `blocked` | Retained contact planes leave no residual above tolerance. |
| `initial_overlap` | The initial pose strictly penetrates admitted geometry; no correction applied. |
| `iteration_limit` | The sample budget ended with projected movement remaining. |
| `stalled` | Numerical progress stopped or a later segment began penetrating. |

`unresolved` is true for `initial_overlap`, `iteration_limit` and `stalled`.
`blocked` is a resolved collision stop, not a claim that the requested destination
was reached. Even complete results are observations, not reservations against
future movement of blockers.

## Queued execution and saves

Submit `KinematicCommand::MoveAndSlide { displacement, margin, max_slides }` through
`queue_kinematic_command`. Only ordinary kinematics may execute it; controller,
platform, fixed and dynamic authority rules are unchanged. The request resolves
from the reconciled body pose at its next accepted positive solver boundary.
Pause/inactivity defer it, cancellation is immediate, and the last valid active
command supersedes earlier commands for the same body. Failed admission preserves
an earlier valid target. The complete requested velocity is checked before clipping,
and the resolved endpoint's local frame and velocity are checked again after sliding.

The command applies the returned endpoint, including bounded partial progress.
`Applied` does not imply `slide.unresolved == false`: callers inspect both.
`KinematicMotion.slide` retains the complete pre-integration plan, while `end`,
`linear` and `angular` report solved motion. Orientation stays fixed. The body holds
at the endpoint with zero velocity after the command's one accepted step.

The solver receives **one endpoint target**, not timed per-segment impulses.
Ordered segments describe the geometric plan; they do not promise piecewise dynamic
pushing, continuous relative-motion collision prevention, or matching intermediate
rendered positions. Other queued bodies see the same pre-command geometry.

Pending intent, sampled plans, terminal receipts and historical hit identities
survive exact saves. Restore reconstructs projection decisions from saved segments,
checks request/endpoint/history consistency and never samples live obstacles or
executes movement. Catalog version 5 advertises `test_slide` and `move_and_slide`;
rebuild native CLI and Wasm together. Exact saves retain their simulation/catalog
identity requirements; this is not cross-version save migration.

## Verification

```sh
cargo test --locked -p engine_runtime --test it -- slide_test:: kinematic_commands:: kinematic_sweeps:: motion_test:: recovery_test::
node crates/engine_runtime/examples/verify_slide_test.mjs test-results/slide-proof
```

The existing pusher/wall fixture covers walls, corners, 3D crease motion, narrow
passages, compound gaps/movers, round convex and rotated sources, angled surfaces,
filtering, touch/penetration, limits, hypothetical poses, query purity, queued
execution, pause, cancellation, supersession, target expiry and saved continuation.
Additional Rust checks exercise malformed input, corrupted plans/history, activation,
authority, redirected velocity limits, orientation preservation and rounding stalls.
The verifier compares complete native-dev/release-Node-Wasm results and state,
retaining compressed traces and artifact hashes. It requires pinned tools and
12 GiB free and reuses the repository target with two Cargo jobs. No new game,
private target, GPU, browser-input or performance claim.

[Acceptance evidence](../evidence/slide-tests-acceptance.json) records the verified source,
checks, discovery and scoped storage cleanup.
