# Top-down XY movement

`Physics2dPlugin` provides a dedicated swept circle motor for top-down games.
This is physical movement in the same XY world as dedicated 2D bodies, tiles,
queries and sensors. It has no gravity, world-up direction, jumping, stairs,
ground snap or support carry. The platformer `CharacterMotor2d` remains a separate
contract.

## Authoring and control

Put these components together on an entity:

- `engine.transform3d@1`: the XY scale is the full circle diameter; Z remains
  presentation depth. Normal planar, positive uniformly scaled parent rules apply.
- `engine.rigid_body2d@1`: `kind: "kinematic"`, `lock_rotation: true`.
- `engine.collider2d@1`: `shape: "circle"`, `sensor: false`.
- `engine.top_down_controller2d@1`: positive `max_speed` (0.01–100 m/s),
  `skin_width` (0.001–0.2 world meters and at most one quarter of world diameter),
  `max_slide_iterations` (1–8, default 4).
- `engine.top_down_motor2d@1`: `desired_velocity: [x,y]`, optionally omitted for
  zero, and `intent_mode: "held"` by default. Leave `receipt` absent/null in authored scenes.

At most 64 top-down motors may exist alongside the existing 64 platformer
characters and 2,048 total physics bodies. A top-down entity cannot also own a
platformer motor/controller, character platform or tile map. Existing 2D/3D
transform ownership validation also applies.

Call `set_top_down_velocity(world, entity, [x,y])` or edit the typed motor before
`physics2d.step`. Intent is **held** until explicitly replaced, including after
save/restore. Write zero to stop. Input components accept finite axes within
±1,000 m/s; the controller clamps vector magnitude to `max_speed`, so diagonal
movement does not gain speed. Ordinary `set_velocity` rejects top-down actors.
For one-tick control, use `submit_top_down_velocity_once(world, entity, [x,y])`
or set `intent_mode: "once"`. Physics records that mode in the receipt, then clears
intent to zero/held before publishing its cache, even when collision blocks all
movement. A queued once command survives save/restore and zero-time reconciliation;
it is consumed by the next physical tick. Replacing it with held zero cancels it.

For ordinary motor movement, only `physics2d.step` moves their bodies. Post-step control edits fail completed
world consistency validation.

## Restarting or respawning an actor

An explicit authored pose edit before `physics2d.step` teleports an actor. Stop
the motor's held intent in that same system; do not zero `RigidBody2d.velocity`
or `angular_velocity`. For motor-owned bodies those fields are solver outputs,
even though ordinary dynamic bodies accept velocity controls. Do not replace the
rigid body, alter cached physics resources, or forge a movement receipt to reset it.

For an unparented actor, reset its XY position while preserving presentation Z:

```rust,ignore
use engine_core::{EngineWorld, Transform};
use engine_physics2d::set_top_down_velocity;

fn respawn(world: &mut EngineWorld, id: &str, spawn: [f32; 2]) -> Result<(), String> {
    let pose = world.get_mut::<Transform>(id).ok_or("Missing actor transform")?;
    pose.translation[0] = spawn[0];
    pose.translation[1] = spawn[1];
    set_top_down_velocity(world, id, [0.0, 0.0])
}
```

Register the calling system with `.before("physics2d.step")`. If another game
system writes movement intent, explicitly order reset after it or skip normal
movement input on the reset tick; otherwise that system may replace the stop
intent. Edge-detect the restart action in game state. Reset health, objectives and
other game-owned state separately. A parented actor's `Transform.translation` is
local to its parent, so supply a local spawn pose rather than a world coordinate.

Choose a non-overlapping spawn position. The next physics step reconciles the
teleport, consumes zero intent and publishes the new measured velocity/receipt.
`set_top_down_velocity` also cancels a queued one-shot command; it retains the
previous receipt as historical evidence until the next motor step. If a navigation
follower owns the actor's intent, release that ownership through its supported
contract before taking manual control (see [following](navigation2d-following.md)).

For a complete new runtime, the host's restart/recreation of the initial scene
also resets solver state. A checkpoint restore instead resumes the saved run;
it is not a fresh-game reset. The regression
`restart_teleports_and_stops_a_moving_motor_without_writing_solver_velocity` in
`crates/engine_physics2d/tests/top_down.rs` exercises a moving actor, reset, and
uninterrupted versus restored continuation.

## Collision and observations

The motor sweeps the circle through the requested fixed-tick displacement and
slides its remaining motion along collision normals. GJK shape casts may stop
conservatively outside the requested skin distance; ideal contact-distance
optimality is not promised. It excludes self and
sensors and respects both collision masks. Tiles, polygons and compound shapes
use their actual physical geometry. One-way platforms and one-way tiles are
solid from every direction for this motor; they do not grant support or carry.

Sweeps are bounded by `max_slide_iterations`. If the budget runs out, unapplied
movement is discarded and `iteration_limit_reached` is reported. Initial
penetration beyond the contact tolerance stops motion with `started_overlapping`;
there is no hidden teleport/depenetration policy. Fix the overlapping placement
through an explicit pose edit. Contact tolerance is 0.00001 world meters.

The typed `TopDownReceipt2d` records:

- Completed simulation `tick`, world `start_position` and actual solver
  `end_position`.
- Observed `intent_mode`, preserving whether physics consumed held or once intent.
- Speed-limited `requested_translation` and actual `applied_translation` in
  world meters. The applied value includes floating-point position rounding.
- `blocked` when geometric obstruction reduced movement, initial overlap stopped
  it, or the slide budget exhausted. Free-space rounding alone is not a collision.
- `started_overlapping`, `iteration_limit_reached`, sorted unique hit UUIDs
  (at most eight) and `hits_truncated` for a larger initial overlap set.

Receipt fields are outputs, separate from held intent. `receipt: null` means no
motor tick has completed. A zero-delta candidate edit retains the previous receipt
and may replace future intent. A receipt describes its recorded tick; later
teleports or removed obstacles do not rewrite that history. Hit UUIDs are historical completed-world provenance, not ownership references;
they neither remap nor require a touched level wall to travel with a persistent
actor. Real navigation/map bindings remain separate entity references.

Platformer sweeps resolve first. Top-down motors then resolve in stable UUID order;
later motors see earlier resolved endpoints. Other moving colliders are sampled
at the reconciled start pose. This is not relative-motion CCD, reciprocal crowd
avoidance or a guarantee against an independently moving obstacle overlapping an
actor later in the tick. Such an overlap is visible on the next motor step.

## Checkpoints and verification

Held intent, completed receipt, movement authority and complete Rapier solver state
are saved together. Validation checks bounds, canonical hit identities, receipt
arithmetic/clock and component/backend agreement. The physics backend identity is
versioned for this additional state; old incompatible solver checkpoints are not
migrated. A no-op world reconciliation does not consume intent or advance receipts.

Focused tests cover high-speed wall blocking, tangent sliding and retreat,
diagonal speed, tile geometry, stable motor order, filtering, explicit stopping,
parented motion, initial overlap, slide-budget exhaustion, invalid ownership and
tampered saves:

```sh
cargo test -p engine_physics2d --test it --locked -- top_down::
node crates/engine_physics2d/examples/verify_physics2d.mjs
```

The existing exact physics proof now includes seven top-down trials, each with
32 restored continuation ticks. It compares complete native/Wasm outputs,
including solver bytes, snapshots and receipts, without normalization/tolerances.
[Continuous Navigation2D following](navigation2d-following.md) connects explicit XY
grids to this motor through one-tick commands and completed physical receipts.
