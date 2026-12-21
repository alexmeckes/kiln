# Ordinary transform constraints

Use `engine.transform_constraint@1` to aim an ordinary entity at a target, copy
its position or orientation, or combine position and rotation. `FeaturesPlugin`
registers the component, its runtime state and the fixed-tick solver. This is
useful for a turret, attached visual prop or nonphysical follower. Physical
movement remains with physics; skeletal joints use the separate
[joint constraints](animation-modifiers.md).

## Author a constraint

Add this component alongside `engine.transform3d@1`, using a real target UUID:

```json
{
  "target": "ba8a0000-0000-4000-8000-000000000001",
  "enabled": true,
  "weight": 1.0,
  "position": { "offset": [0, 1, 2] },
  "rotation": {
    "kind": "aim",
    "local_forward": [0, 0, -1],
    "local_up": [0, 1, 0],
    "world_up": [0, 1, 0]
  }
}
```

Either channel may be omitted; at least one is required. Position offsets are
**world-space meters**, independent of target rotation and scale. Rotation copy
uses `{"kind":"copy","offset":[0,0,0,1]}`: the target world quaternion multiplied
by this normalized XYZW offset. Aim maps explicit orthogonal unit local axes to
the target direction and projected world up. Coincident targets and direction/up
collinearity preserve the prior rotation and report `degenerate_aim`; a later
valid sample recovers automatically. Position can still update in that sample.

Weight defaults to one and is in `[0,1]`. Every real tick blends from the current
owner world pose toward the target pose: linear position and shortest-arc
quaternion rotation. Partial weight therefore converges over successive ticks;
it is not a time-based speed or spring. Aim uses the owner position after any
position copy. Local scale and unowned channels remain unchanged.

Optional `position.damping` adds [critically damped position following](damping.md)
with saved world velocity, a response time and speed cap. Optional
`rotation.damping` adds angular response to aim or copy, using
`{response_seconds:0.25,max_angular_speed:4}` in radians/second. Either requires
weight one. Reset clears linear/angular momentum without moving the owner. Pause
and target expiry preserve historical samples. Degenerate damped aim holds both
orientation and angular momentum until its direction is valid again.

Discover `engine.transform_constraint@1` and `engine.transform_constraint_state@1`
through the normal [focused catalog](../guides/discovery.md). Persist authored components
through guarded scene operations. Do not author the runtime state.

## Ownership and ordering

At most 128 constraints may exist in a scene. A stable topological order includes
target ancestors and owner parents. Cycles, self-targets and a target descending
from its own constrained owner reject. All samples and outputs stage before any
constraint writes; an invalid later result cannot publish a partial graph.

`features.transform_constraints` runs after animation, sequences, runtime tweens,
path movement and installed 2D/3D physics; the ragdoll bridge also publishes its
pose first. Camera, trail and particle consumers run afterward. Custom movement
systems should explicitly run before `features.transform_constraints`; custom
consumers should run after it. Callbacks remain serial.

Only selected translation/rotation channels are owned, including when disabled
or at weight zero. Legacy animation, sequence aliases, runtime tweens and path
translation cannot share those channels. Scale and other unowned channels remain
available subject to frame validation. Constraints reject physical owners,
rigs/joints and ancestors of physical bodies. They may follow a physical target.
Arbitrary trusted game callbacks must honor this ownership contract themselves.

Frames must be finite, positive-scale and representable as translation, rotation
and scale without shear. A rotation-controlled entity needs a uniformly scaled
composed parent frame. Translation and offsets are bounded to ±100,000; local
scale is 0.001–1,000 and composed sampled scale is 0.001–100,000. These are
admission bounds, not guarantees of useful precision at their extremes.

## Lifetime, pause and saves

Initialization captures owner and target incarnations without moving the owner.
Global pause and inherited inactivity freeze sampling. Drawing never advances a
constraint. A zero-time edit preserves existing sampled history.

All configuration fields, including weight and enabled, are pinned. A changed
configuration latches `source_changed` on the next active tick. A missing target,
missing target transform or changed target incarnation latches `target_expired`.
Neither condition silently resumes, even if the UUID or old source returns.
The component explicitly retains its target reference on deletion, so ordinary
[entity batches and deferred deletion](../architecture/entity-lifecycle.md#explicit-reference-cleanup)
can complete while the next sample settles
expiry. Reference enumeration, prefab remapping and new-work incarnation guards
remain intact; other components keep their default deletion protection. Complete
candidate validation still runs.
Adopt the current source and live target explicitly before the solver:

```rust
engine_features::reset_transform_constraint(world, owner_id)?;
```

Reset holds the current pose; the next real active tick applies the new binding.
It validates before replacing the old state. Disabled and zero-weight constraints
still detect source changes and target expiry while active.

Saves retain source, incarnation pins, sampled tick, local input/output and
owner/parent/target world frames. Restore validates the captured solve without
resampling a moved target or overwriting later zero-time transform edits. Missing
or malformed runtime state rejects. Saved expiry and pending source edits remain
observable. `ready`, `source_changed`, `target_expired` and `degenerate_aim` are
explicit statuses rather than events in the diagnostic ring.

## Repeatable verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_features --test it --locked -- transform_constraints::
CARGO_BUILD_JOBS=2 cargo test -p engine_physics --test it --locked -- transform_constraints::
CARGO_BUILD_JOBS=2 cargo test -p engine_physics2d --test it --locked -- transform_constraints::
node crates/engine_features/examples/verify_transform_constraints.mjs NEW_DIRECTORY
```

The small fixture checks independent aim/follow geometry, parent conversion,
dependency ordering, pause, source edits, target deletion/recreation/reset and
complete native/Wasm checkpoint continuation. Damping adds scalar/vector oracles,
retained linear/angular momentum, wrapped angles, sign-equivalent quaternions,
target reversals, teleport resets and forged velocity/time
rejection. Integration tests reject malformed
state and competing authority. Physics tests cover both plugin install orders.

After rebuilding the matching native CLI and release `web/pkg`, run:

```sh
node scripts/check-transform-constraints-browser.mjs --output NEW_DIRECTORY
```

This uses stock Rust-produced checkpoints and real WebGPU/WebGL rendering,
compares complete next/future state and save continuation, and captures visible
aim changes. Browser pause evidence is repeated drawing without fixed ticks;
the native/Wasm fixture separately exercises the engine pause control. This does
not claim native device rendering or mobile acceptance. Both helpers reuse the
shared SDK target, require 12 GiB free and reject existing output directories.
No game project or private compiler cache is created.

See the [acceptance record](../evidence/transform-constraints-acceptance.json) for tested
builds, the batched-deletion integration fix and evidence limits.
