# Collision-aware platform movement

`queue_platform_move` connects the existing kinematic command queue to marked
2D/3D character platforms. A platform first resolves its collision-checked path;
character carry, end-frame queries and swept pushes then consume that **resolved
movement**, before the solver executes it. Riders never receive the unexecuted
portion of a clipped command.

```rust
use engine_core::rotation_move::RotationMove;
let platform = world.entity_lifetime(platform_id).ok_or("Missing platform")?;
let ticket = engine_physics::queue_platform_move(world, &platform, RotationMove {
    displacement: [0.0, 0.05, 0.0],
    pivot: [0.0; 3],
    axis: [0.0, 1.0, 0.0],
    angle: 0.0,
    max_pair_tests: 16384,
    max_samples: 16384,
})?;
```

Use `engine_physics2d::queue_platform_move` and axis `[0,0,1]` for XY. This is a
trusted Rust operation before `physics.step` / `physics2d.step`. It submits
`KinematicCommand::MovePlatform`; cancellation, acknowledgement, supersession,
incarnation expiry and saved pending work reuse [kinematic commands](kinematic-commands.md).
Discover `platform_move` inside the dimensional `kinematic_contract` descriptor.

## Explicit authority and bounds

The target must have `CharacterPlatform` / `CharacterPlatform2d`, a kinematic
body and its existing solid box geometry, or a box or compound in tilting mode. Ordinary movement commands still reject
marked platforms. [Kinematic batches](kinematic-batches.md) continue to accept
ordinary bodies only; platform commands are individually resolved against sampled
external geometry, not coordinated with each other.

The authored body velocity and angular intent must be zero, including 3D
`yaw_speed`. Submit successive requests to drive a multi-tick lift or bridge.
This avoids competing velocity and command drivers. Authority is checked again
at execution; cancellation or failure introduces no command motion. An admitted
command executes once, then restores the platform's velocity-driven backend type
and holds with zero velocity. Existing velocity-authored platforms retain their
existing API and behavior.

An upright platform uses a **centered box and center of mass**, zero pivot, and at
most **pi/16 radians per command**. XY turns use +Z; 3D turns use +Y, preserving
upright yaw. Negative angles reverse the turn. A nonzero angle requires the
platform's existing `rotating:true` opt-in. One-way 2D tops remain upright.
A custom offset center of mass rejects with `UnsupportedBody`. Other 3D axes and
geometry require the explicit [tilting mode](#tilting-3d-platforms).

Requested speed must fit the existing platform contract before collision planning:

- XY translation: at most 100 m/s per axis; rotation at most 6 rad/s, with combined
  center/tip speed at most 100 m/s for rotating platforms.
- 3D translation: at most 10 m/s per axis; yaw at most 1 rad/s, with combined
  center/tip speed at most 10 m/s for rotating platforms.

The complete geometry search shares the request's pair/contact budgets, each
1..65,536. It rejects incomplete work rather than applying a partial plan.
Unsupported geometry and numerical failure also reject before command publication.
The queue retains its 128-record capacity. Coordinates and local-pose/velocity
admission retain existing limits.

## Tilting 3D platforms

Set `tilting:true` with `rotating:true` on `CharacterPlatform` for a ship deck, a
seesaw or any carrier that pitches and rolls:

```json
"engine.character_platform@1": { "rotating": true, "tilting": true }
```

- The body is kinematic with zero velocity and zero `yaw_speed`. Platform moves are
  its only driver. Any authored orientation is admitted.
- The collider is a solid box or a compound within the ordinary compound part limit,
  with any center of mass derived from its parts. Explicit body-mass overrides remain
  unsupported on platforms. The move still pivots about the body origin.
- A command turns about any world unit axis, at most pi/16 radians. Speed limits are
  unchanged, with tip speed measured to the farthest corner of the collider's local bounds.
- The capsule stays upright. Slope limits still apply, so a deck steeper than the
  controller's `max_slope_angle` no longer supports a rider.

**The deck stays solid when a rider's carry is obstructed.** The rider keeps whatever
carry was possible, slides along the deck and reports `carry_blocked`;
`blocked_platform` stays empty. This also applies when a tilting platform pushes a
character. Upright platforms keep the exclusion described below.

Riders grounded on the same tilting platform share its frame. Their carry ignores one
another, then each rider's own movement is swept against the others' end-of-tick
poses. Closely packed riders therefore move together in every UUID order. A rider that
jumps leaves the shared frame on that tick. A rider joins the frame on the tick after
landing; until then a close neighbour can still obstruct its carry for one tick.

By default a rider neither turns with the platform nor keeps its velocity when it
jumps. Add the component below for both.

## Riding: heading, momentum and deck position

Add `engine.character_ride@1` to a 3D character to make it belong to whichever
`CharacterPlatform` it stands on, whether that platform translates, yaws or tilts:

```json
"engine.character_ride@1": {}
```

| Field | Meaning |
| --- | --- |
| `turn` | Default true. Turn the character's transform with the platform |
| `inherit_velocity` | Default true. Keep the platform's velocity after a jump or lost support |
| `carry_yaw` | Output: how far the platform turned about world Y this tick |
| `velocity` | Output: velocity of the supporting platform or character at the feet, zero on other ground. While airborne, the retained momentum |
| `attachment` | Output: platform lifetime, foot position in the platform's frame and relative yaw |

- **Heading** is the twist of a rotation about world Y. It depends only on the deck's
  orientation, so pitching and rolling never add up to a turn. A game that writes an
  absolute heading, such as a mouse look, sets `turn:false` and adds `carry_yaw`.
  Author decks with local +Y up: a platform turned nearly upside down has no defined
  heading.
- **The foot** is the center of the capsule's lower cap. On a tilting platform a ride
  carries this point instead of the capsule center, so the feet stay on one spot while
  the upright body leans relative to the deck. Platform scale is not applied to it.
- **A jump** adds the platform's vertical speed to `jump_speed` and keeps its X/Z
  velocity in the air. On a deck moving at constant velocity it lands where it began.
  A deck that turns or accelerates meanwhile moves away from that straight flight, and
  an airborne character does not turn.
- **In the air** the retained velocity is swept against the world. An obstacle, or a
  platform that slowed down, takes away only the speed relative to itself. Landing
  on a platform takes its velocity, landing on another character takes and follows its
  X/Z velocity, and any other ground ends the momentum. Dynamic bodies and unmarked
  kinematic bodies give no momentum. A velocity-driven platform met in the air pushes
  the character aside without reducing its retained velocity. A game may
  edit `velocity` before `physics.step`, for example for drag or when entering water.
- **The attachment** stays while airborne, measured from the platform last stood on, and
  clears on landing elsewhere or when that platform's lifetime ends. It never sets the
  carry, but an airborne character still shares the frame and co-riders of the platform
  it names, so edit `velocity` rather than `attachment`. Like motor `support`, it is an
  entity reference: set it to null before moving a persistent character to another
  scene, even while airborne.

`max_speed` still limits only the character's own movement. A ride needs a world-Y
character, so it rejects `CharacterFrame`. With `CharacterMotion`, whose receipt owns
the turn, set `turn:false` and add `carry_yaw` to the next request's `delta_yaw`.

## Choosing what can stop a move

`queue_platform_move` stops at every solid the platform can collide with, including
a stray projectile. `queue_platform_move_with` takes a `PlatformObstacles` value for
one command, in 2D and 3D:

| Value | What can stop the platform |
| --- | --- |
| `All` | Every colliding solid. The default |
| `Groups { memberships }` | Only solids whose collision memberships intersect the nonzero mask |
| `Ignore` | Nothing. The platform follows the request exactly |

```rust
use engine_core::kinematic_commands::PlatformObstacles;
// Rocks stop the ship; cannonballs and other hulls in their own groups do not.
let obstacles = PlatformObstacles::Groups { memberships: ROCKS };
engine_physics::queue_platform_move_with(world, &ship, request, obstacles)?;
```

Ordinary masks, sensors and pair exceptions still apply first, and character
controllers never stop a platform. The choice affects path planning only: an ignored
dynamic body is still pushed by the solver, and riders still collide with everything.

A body without a collision-groups component belongs to every group, so it matches
every mask. Give projectiles and hulls explicit memberships. Chosen groups must hold
only convex or compound solids: a heightfield or triangle mesh within reach rejects
the move with `QueryFailed`, as it does by default.

Planning treats other platforms as stationary, so two closing hulls can end a tick
overlapped, and strict overlap stops a planned move. Large compounds can also exceed
the pair budget. For such bodies use `Ignore`, or leave them out of `Groups`, and
resolve hull contact in the game with a few simple shapes. In 3D, `Groups` skips
bodies that the move cannot reach without spending pair tests; nearby bodies still
count every child pair. An `Ignore` receipt reports no hit and no pair tests.

## Collision, carry and push

Planning uses the existing [rotation sweeps](rotation-sweeps.md) on a single
linear-COM/short-turn path. The earliest impact clips translation and rotation
together; the resolved path runs over the **whole fixed tick**. Ordinary turn or
batch subdivision preserves this path over the same elapsed time. Nonpenetrating contact
uses [certified separation](contact-motion.md), so a clipped platform can reverse
away. Strict overlap stops; explicit `Recover` placement does not carry riders.

Capsule character controllers are excluded from the platform's obstacle search,
so an attached rider does not stop its own carrier. By default other bodies use ordinary
mutual masks, pair exceptions and stationary reconciled geometry. This does not
predict other queued movers or dynamic-body response.

Characters sweep their carry against other obstacles using the clipped platform
motion. Rotating carry uses bounded short arc segments; the capsule stays upright.
Scratch queries disable implicit carrier friction, preventing double carry.
The existing 2D relative sweep and the new commanded-platform 3D sweep catch fast
crossings between endpoints and select one earliest additional push per character,
with UUID tie ordering. A clipped-away crossing produces no push. One-way rules,
jump/drop behavior and collision exceptions retain their existing meanings.

Motor `requested_carry`, `applied_carry`, `carry_blocked`, `blocked_platform` and
`pushed_by` are completed physics observations. `pushed_by` is now also available
on 3D `CharacterMotor` for commanded-platform crossings. These are declared live
entity references, with ordinary reference validation/cleanup.

**A blocked rider does not automatically stop the platform.** The rider remains
constrained by its wall/ceiling sweep; an obstructed upright carrier is excluded until
separation so end-pose recovery cannot shove the character through that obstacle.
The game reads the receipts and decides whether to stop issuing commands, reverse,
apply damage or move the character to safety. This primitive does not implement
coupled crushing or simultaneous multi-platform wedges.
Legacy 3D velocity platforms retain their existing carry-only crossing policy.

## Saves and verification

The command's `motion.rotation` retains the original request, starting pose, one
resolved segment, impact geometry and work counts. `motion.end` and final-slice
velocities record solver output. Support, blocked/push references and motor carry
receipts remain checkpoint state. Pending work and static receipts restore without
resampling collision geometry. The next positive step rechecks live authority and
incarnations. A save during a multi-tick lift captures the accepted boundary,
including the next pending request; saves never capture a solver tick in flight.

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_runtime --test it --locked -- platform_moves::
node crates/engine_runtime/examples/verify_platform_moves.mjs NEW_OUTPUT_DIRECTORY
```

The existing body-query fixture adds a capsule rider and covers clear/clipped
lifts, a ceiling obstruction, clear/blocked rotation, fast crossings and crossings
clipped away before reaching the capsule, pause, cancellation and exact mid-lift
save continuation. Rust tests cover authority/bounds, corrupted histories,
replacement and coexistence with ordinary turns that subdivide the solver.
The verifier compares complete native-dev and release Node-Wasm snapshots and
checkpoints using the shared cache. Tilting rides, packed riders, rails, an external
obstacle, a pinning second hull and exact restore are covered by
`cargo test -p engine_physics --test it --locked -- tilting_platforms::`; heading,
jumps, crowds and lost support by the same command with `character_ride::`. No new game, GPU, device or performance claim.

Recorded acceptance pins the verified sources,
checks and artifacts. Earlier acceptance records retain their original scope.
