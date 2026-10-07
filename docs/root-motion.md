# Translation root motion

`engine.root_motion@1` extracts translation from a blend graph and exposes it as
checkpointed intent. The animation system keeps the selected visual root axes at
their rest values. A game system decides whether to apply the displacement to an
ordinary transform, a character controller, or a physical body.

This first contract supports translation on graph-owned rigs. It does not extract
rotation, retarget skeletons, apply IK, move bodies automatically, or extract from
standalone Rig/AnimationMachine playback. Those owners are rejected during scene
validation rather than silently producing incomplete motion.

[Explicit retargeting](retargeting.md) prepares ordinary input clips before
playback. The separate [two-bone IK modifier](ik.md) runs after root-motion
extraction and visual-axis stripping, without changing the extracted delta.

## Authoring

Put the component on the entity that owns both `engine.rig@1` and
`engine.animation_blend_graph@1`:

```json
{
  "engine.root_motion@1": {
    "source_joint": "72000000-0000-4000-8000-000000000002",
    "axes": [true, false, true]
  }
}
```

The source is an entity UUID, not a joint name or palette index. It must have
`engine.joint@1`, reference the same rig, and be a **direct child** of the owner.
That restriction makes the source translation unambiguously rig-local. A nested
hip beneath an armature node is not automatically converted into this space.
At least one axis must be selected. Existing rig limits still apply: 128 joints,
32 clip leaves, 64 graph nodes, and bounded fixed-tick keyframes.

After the graph evaluates its pose, each selected source translation axis is
replaced by that joint's `rest.translation` value. Unselected translation,
rotation, scale, and descendants retain the graph's normal output. Neither the
owner's transform nor any body is written by root-motion extraction.

## Displacement and graph weights

Each ordinary fixed tick advances every graph leaf once, including zero-weight
and shared leaves. Extraction samples the source translation at the leaf's prior
and new clocks. For a loop crossing it integrates both sides of the seam:

```text
delta = (clip_end - previous_pose) + (new_pose - clip_start)
```

It does not subtract the wrapped pose directly. A one-tick looping clip therefore
contributes its endpoint-to-start travel once on every tick. A nonlooping clip
contributes zero once it holds its endpoint. Missing source translation tracks
use the rest translation and contribute zero.

The graph combines these leaf displacements using the same sampled parameters,
1D interval selection, layer weights, and exact joint masks as pose evaluation:

- A 1D blend interpolates the contributing leaf displacements.
- An override layer interpolates base and overlay displacement when the source
  joint is in its mask. Otherwise it retains the base displacement.
- An additive layer contributes `base_delta + weight * overlay_delta` when the
  source is masked. Its static rest reference has no displacement.

Changing blend weights cannot turn the difference between two absolute clip
poses into movement. For example, switching between a static root at X=100 and a
walking root at X=10 uses the walking clip's tick displacement, not a -90-unit
teleport. Newly selected zero-weight leaves retain their independently advanced
phase; extraction does not restart them.

## Output and consumption

`engine.root_motion_state@1` records:

| Field                  | Meaning                                                                     |
| ---------------------- | --------------------------------------------------------------------------- |
| `delta`                | `[x,y,z]` displacement in rig-local units for the last sample; not velocity |
| `sampled_tick`         | Engine tick when the output was produced, before that tick completes        |
| `advanced`             | Whether this sample integrated one ordinary graph advance                   |
| `source_joint`, `axes` | Exact authored binding used for the output                                  |
| `previous_clips`       | Bounded previous leaf clocks used for independent validation                |

The component is read-only intent for consumers. Reading it does **not** consume
or clear it. A game should register one movement system after
`features.animation_blend`, verify `sampled_tick == context.tick`, and apply it
once. If multiple systems consume the same output, their composition is the
game's explicit responsibility. A checkpointed last-consumed tick can detect an
accidental second application.

Two read-only helpers convert the last output without choosing movement policy:

- `root_motion_parent_delta(world, rig_id)` applies the owner's current local
  scale and rotation. Its result is in the coordinate system of the owner's
  local translation and may be added there by a nonphysical consumer.
- `root_motion_world_delta(world, rig_id)` transforms the displacement by the
  exact composed world matrix, preserving ancestor scale/shear. It excludes
  translation. A character/physics consumer can feed this desired world movement
  into its own collision-aware control.

Both helpers retain the caller's freshness and once-per-tick responsibilities.
An observation made after `Engine::step` normally has `sampled_tick == tick - 1`.
Do not repeatedly apply that observation from render frames. Directly writing a
physical body's transform competes with physics authority; use the controller's
appropriate motion contract instead.

The small [consumer example](../crates/engine_features/examples/support/root_motion_demo.rs)
applies parent-space motion to a nonphysical owner and checkpoints its accounting.
For a physics consumer, also order that game system before `physics.step`.

## Controls, pauses, and restores

Startup, reset, seek, explicit sample, and clip restart are discontinuities and
emit zero. Pausing clears the previous output, and every paused engine tick
publishes a fresh zero output while keeping the visual pose and sampled blend
parameters frozen. Explicit sampling while paused can change that pose and its
weights without moving the owner. Resuming integrates the next ordinary tick.

A control before the scheduled blend system may be followed by a normal advance
in that same engine tick if playback is running. The control itself contributes
zero; that subsequent advance contributes exactly its one-tick travel. To inspect
the control result without advancing, pause first. Game consumers should run
after the final scheduled blend sample, not interleave with control calls.

All output and clock fields participate in snapshots, checkpoints, and saves.
Restore validation recomputes the expected per-leaf advance, graph displacement,
binding, and stripped visual pose. Missing initialized output, altered delta,
wrong source/axes, inconsistent previous clocks, future sample ticks, and late
joint-pose edits are rejected. This establishes internal consistency; it does not
prove that a trusted game plugin applied the desired displacement or respected
collision policy. The game-owned consumer's state must be checkpointed too.

## Verification

```sh
cargo test -p engine_features --test root_motion --locked
node crates/engine_features/examples/verify_root_motion.mjs
```

The Rust cases cover loop seams, one-tick clips, endpoint holds, weight jumps,
override/additive masks, untouched channels, paused controls, coordinate
conversion, no implicit movement, invalid authoring, and atomic rejection of
tampered checkpoints. The conformance example compares complete native and Wasm
results, including extracted output, consumed movement, and exact save
continuation, with no removed fields or floating-point tolerance.
