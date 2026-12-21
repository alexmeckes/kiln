# Translation, yaw and full rotation root motion

`engine.root_motion@1` extracts translation and optional yaw or full XYZ rotation from a blend graph and exposes it as
checkpointed intent. The animation system keeps the selected visual root axes at
their rest values. A game system decides whether to apply the displacement to an
ordinary transform, a character controller, or a physical body.

Yaw is explicitly opt-in; omitted or false preserves translation-only arithmetic
and wire fields. Extraction does not retarget skeletons, apply IK, move bodies automatically, or extract from
standalone Rig/AnimationMachine playback. Those owners are rejected during scene
validation rather than silently producing incomplete motion.

[Explicit retargeting](retargeting.md) prepares ordinary input clips before
playback. The separate [two-bone IK modifier](ik.md) runs after root-motion
extraction and visual-axis stripping, without changing the extracted delta.

## Authoring

Put the component on the entity that owns both `engine.rig@1` and
`engine.animation_blend_graph@1`, or a [state-selected animation controller](animation-controller.md):

```json
{
  "engine.root_motion@1": {
    "source_joint": "72000000-0000-4000-8000-000000000002",
    "axes": [true, false, true],
    "yaw": true
  }
}
```

The source is an entity UUID, not a joint name or palette index. It must have
`engine.joint@1`, reference the same rig, and be a **direct child** of the owner.
That restriction makes the source translation unambiguously rig-local. A nested
hip beneath an armature node is not automatically converted into this space.
At least one translation axis, yaw or full rotation must be selected. With yaw enabled, X/Z
must both be selected or both disabled (yaw-only); Y remains independent. The
source joint's rest X/Z translation must be **exactly zero**, while rest Y is
unrestricted. This defines a centered locomotion pivot: an offset root would
orbit the owner when it turns and cannot preserve this trajectory contract.
Translation-only extraction retains its existing arbitrary rest offsets and
independent axes. Existing rig limits still apply: 128 joints,
32 clip leaves, 64 graph nodes, and bounded fixed-tick keyframes.

After the graph evaluates its pose, each selected source translation axis is
replaced by that joint's `rest.translation` value. Unselected translation,
scale, and descendants retain the graph's normal output. Optional yaw stripping
preserves residual pitch/roll and rest orientation as described below. Neither the
owner's transform nor any body is written by root-motion extraction.

## Displacement and graph weights

A standalone graph advances every leaf once per ordinary fixed tick, including
zero-weight and shared leaves. A controller may synchronize a follower across
0–16 clip ticks; it composes each crossed displacement in the interval's initial
heading frame and sums the turns. Controller fades use only destination-graph
intent, with entry phase changes treated as discontinuities. Extraction samples
the source translation at each prior and new clock. For a loop crossing it
integrates both sides of the seam:

```text
delta = (clip_end - previous_pose) + (new_pose - clip_start)
```

It does not subtract the wrapped pose directly. A one-tick looping clip therefore
contributes its endpoint-to-start travel once on every tick. A nonlooping clip
contributes zero once it holds its endpoint. Missing source translation tracks
use the rest translation and contribute zero.

The graph combines these leaf displacements using the same sampled parameters,
1D/2D selection, layer weights, and exact joint masks as pose evaluation:

- A 1D blend interpolates the contributing leaf displacements.
- A 2D blend uses the same authored triangle or boundary coefficients as its pose.
- An override layer interpolates base and overlay displacement when the source
  joint is in its mask. Otherwise it retains the base displacement.
- An additive layer contributes `base_delta + weight * overlay_delta` when the
  source is masked. Its static rest reference has no displacement.

Changing blend weights cannot turn the difference between two absolute clip
poses into movement. For example, switching between a static root at X=100 and a
walking root at X=10 uses the walking clip's tick displacement, not a -90-unit
teleport. Newly selected zero-weight leaves retain their independently advanced
phase; extraction does not restart them.

## Yaw, curved paths and visual stripping

For source local rotation `Q` and rest rotation `R`, form the normalized
parent-space rest-relative rotation `D = Q * inverse(R)`. Its Y twist is
`T = normalize([0, D.y, 0, D.w])`. The signed heading is in `(-pi, pi]`;
antipodal quaternion signs agree, and the exact 180-degree tie is **positive pi**.
A squared twist length `D.y² + D.w² <= 1e-12` is singular and returns an error.
The extractor does not guess a heading through that singularity. This applies
to sampled poses and every advancing leaf, including zero-weight leaves.

Each leaf contributes the shortest heading increment between its prior and new
sample. At a loop seam it sums the prior-to-end and start-to-new increments;
wrapping back to the start is not a reverse turn. Author motion below 180 degrees
per fixed tick when the direction of a turn matters. The graph blends scalar yaw
increments with exactly its displacement coefficients and masks, including
additive layers. The final absolute yaw increment must not exceed one full turn
(`2*pi`) per tick; excessive or nonfinite output is rejected, not clamped.

With yaw enabled, selected authored translation travel is first unrotated by
**that leaf's previous extracted heading** before blending. A consumer then uses
its old owner orientation to place that body-frame travel, followed by the new
local yaw. This prevents an authored curved path from being turned twice. X/Z
pairing keeps the planar extraction mask meaningful under this conversion.
The initial clip heading is stripped but never automatically applied to the
owner. The owner defines the initial facing; a clip beginning at a nonzero yaw
therefore supplies motion relative to that starting heading. To match its
absolute authored path, compose the initial heading into the owner deliberately.

The visual source rotation becomes `inverse(T) * Q`, retaining residual swing
and the original rest orientation. This is a twist decomposition, not Euler-angle
zeroing. Pure Y motion and exact neutral/antipodal rest samples preserve the
authored rest quaternion bits; general residual swing is normalized. No pitch
or roll is transferred to the owner. Root motion runs before IK, so an IK pose
modifier neither changes nor re-extracts the emitted motion.

## Full XYZ rotation

Set `rotation:true` with `yaw:false` (or omitted). Translation `axes` must be
all true or all false, and the source rest translation must be exactly zero on
all axes. This centered pivot prevents unrepresented orbit offsets. The direct
child/graph ownership restrictions still apply.

For normalized `D=Q*inverse(rest)`, each tick extracts
`inverse(previous_D)*new_D`. Loop seams compose previous-to-end and start-to-new;
the wrap itself is not reversed motion. Translation is unrotated by previous_D
before consumption. Synchronized controller intervals compose each crossed
translation and quaternion in their starting frame, including noncommuting
pitch/roll/yaw. The initial clip orientation is stripped, not applied to the
owner. Source visual rotation becomes its exact authored rest quaternion.

Leaf orientation increments become shortest rotation vectors, which use the
same graph weights and joint masks as displacement. The resulting vector is
bounded to `2*pi` before conversion to a canonical quaternion. This is an
explicit log-space blend, not Euler interpolation, physical angular velocity or
winding preservation. Author sub-180-degree steps; a multi-step interval records
its net orientation, not the number of revolutions. The exact half-turn sign tie
uses the first nonzero X/Y/Z component positive.

`delta_rotation` is a canonical unit `[x,y,z,w]` quaternion; identity is omitted
on the wire. `rotation` records the authored flag. Both default to the legacy
representation when disabled. `resolved_root_motion_pose_intent` returns
translation and quaternion for full-capability consumers; it also converts
legacy resolved yaw intent. `root_motion_parent_transform` applies translation
in the old frame, then this local turn. It retains duplicate-tick and positive
uniform-frame checks. The yaw-only `resolved_root_motion_intent`, planar motion
warping and upright capsule bridge reject full rotation explicitly. Full
rotation extraction never silently rotates a physics body.

## Output and consumption

`engine.root_motion_state@1` records:

| Field                         | Meaning                                                                                                |
| ----------------------------- | ------------------------------------------------------------------------------------------------------ |
| `delta`                       | `[x,y,z]` displacement for the last sample; with yaw, in the previous-heading body frame; not velocity |
| `delta_yaw`                   | Signed local-Y turn in radians, bounded to ±`2*pi`; zero/default omitted on the wire                   |
| `sampled_tick`                | Engine tick when the output was produced, before that tick completes                                   |
| `advanced`                    | Whether this sample integrated one ordinary graph advance                                              |
| `source_joint`, `axes`, `yaw`, `rotation` | Exact authored binding; false/default yaw omitted on the wire                                          |
| `previous_clips`              | Bounded previous leaf clocks used for independent validation                                           |

The component is read-only intent for consumers. Reading it does **not** consume
or clear it. A game should register one movement system after
`features.animation_blend`, verify `sampled_tick == context.tick`, and apply it
once. If multiple systems consume the same output, their composition is the
game's explicit responsibility. A checkpointed last-consumed tick can detect an
accidental second application.

Two read-only helpers convert the last translation output without choosing movement policy:

- `root_motion_parent_delta(world, rig_id)` applies the owner's current local
  scale and rotation. Its result is in the coordinate system of the owner's
  local translation and may be added there by a nonphysical consumer.
- `root_motion_world_delta(world, rig_id)` transforms the displacement by the
  exact composed world matrix, preserving ancestor scale/shear. It excludes
  translation. A character/physics consumer can feed this desired world movement
  into its own collision-aware control.

Both helpers retain the caller's freshness and once-per-tick responsibilities.
Read them **before** changing the owner's rotation. For a nonphysical transform
consumer, `root_motion_parent_transform(world, rig_id, last_consumed_tick)`
returns a complete candidate instead: it requires `sampled_tick == world.tick()`
and rejects a duplicate or future last-consumed tick. It first adds displacement
through the old local rotation/scale, then postmultiplies the local rotation by
the extracted yaw/full quaternion. With either rotation mode enabled, local and composed frames must have positive
uniform scale without shear (relative matrix tolerance `1e-5`). Zero translation
and zero yaw preserve the corresponding transform bits exactly. The helper does
not write the transform or update accounting; the caller commits the candidate
and its checkpointed consumed tick together in one scheduled system. It performs
no collision checking and must not substitute for physical movement authority.

An observation made after `Engine::step` normally has `sampled_tick == tick - 1`.
Do not repeatedly apply that observation from render frames. Directly writing a
physical body's transform competes with physics authority; use the controller's
appropriate motion contract instead.

For upright capsule characters, the optional [physics bridge](character-root-motion.md)
submits the graph's travel and yaw to swept displacement control. Its bound visual
rig follows the resolved body, and its receipts expose requested versus actual
motion. Do not also run a direct-transform consumer on that rig.

The small [consumer example](../../crates/engine_features/examples/support/root_motion_demo.rs)
applies parent-space motion to a nonphysical owner and checkpoints its accounting.
The [turning consumer](../../crates/engine_features/examples/support/root_motion_yaw_demo.rs)
uses the guarded candidate-transform helper for a curved locomotion clip.
For a physics consumer, also order that game system before `physics.step`.

## Controls, pauses, and restores

Startup, reset, seek, explicit sample, and clip restart are discontinuities and
emit zero translation/yaw and identity full rotation. Pausing clears the previous output, and every paused engine tick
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
binding, and stripped visual pose. Missing initialized output, altered displacement/yaw,
wrong source/axes/yaw/rotation, inconsistent previous clocks, future sample ticks, and late
joint-pose edits are rejected. This establishes internal consistency; it does not
prove that a trusted game plugin applied the desired displacement or respected
collision policy. The game-owned consumer's state must be checkpointed too.

## Verification

```sh
cargo test -p engine_features --test it --locked -- root_motion::
cargo test -p engine_features --test it --locked -- root_motion_yaw::
node crates/engine_features/examples/verify_root_motion.mjs
```

The Rust cases cover loop seams, one-tick clips, endpoint holds, weight jumps,
override/additive masks, untouched channels, paused controls, coordinate
conversion, no implicit movement, invalid authoring, and atomic rejection of
tampered checkpoints. Yaw cases add closed curved loops without double turning,
initial headings, scaled/rotated owners, residual swing, antipodal signs, the
180-degree tie, singular twists, yaw-only layers and guarded consumption.
The conformance example compares complete native and Wasm
results, including extracted output, consumed movement, and exact save
continuation, with no removed fields or floating-point tolerance.

See [advanced animation](advanced-animation.md) for bounded motion warping, shared-body IK and explicit moving-surface foot anchors. Custom root-motion consumers use `resolved_root_motion_intent` after `features.motion_warp`; raw extraction remains in `RootMotionState`.

Full rotation verification: `cargo test -p engine_features --test it --locked -- root_motion_full::
root_motion_yaw:: root_motion:: animation_controller::`
and `node scripts/check-animation-expansion.mjs test-results/NEW-ANIMATION-PROOF`.
The latter reuses SDK native/release-Wasm caches and compares entire results.
