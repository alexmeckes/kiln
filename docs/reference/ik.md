# Two-bone inverse kinematics

`engine.two_bone_ik@1` bends a direct three-joint chain toward a target after the
rig's base animation is sampled. It works with standalone rig playback,
animation machines, and blend graphs. Graph root-motion extraction and axis
stripping happen before IK; IK never moves a physical body or extracts motion.

The two-bone modifier changes only the root and middle joints' local rotations. Their
translations and scales, the tip's local rotation, and unrelated joint poses
remain unchanged. This is positional two-bone IK, without an orientation target,
bone stretching or collision avoidance. The optional [animation modifier contracts](animation-modifiers.md) add sampled foot planting and ordered orientation constraints, including tip orientation; they do not change the positional solver.

## Authoring and discovery

Register `FeaturesPlugin` for playback or `FeaturesTypesPlugin` for the authored
types. Discover both schemas with `engine schema`. Put the modifier on its own
entity; all references are canonical entity UUIDs and participate in prefab
remapping:

```json
{
  "engine.two_bone_ik@1": {
    "rig": "79000000-0000-4000-8000-000000000001",
    "root_joint": "79000000-0000-4000-8000-000000000002",
    "middle_joint": "79000000-0000-4000-8000-000000000003",
    "tip_joint": "79000000-0000-4000-8000-000000000004",
    "target": "79000000-0000-4000-8000-000000000005",
    "pole": "79000000-0000-4000-8000-000000000006",
    "weight": 1.0,
    "enabled": true
  }
}
```

`weight` defaults to 1 and must be finite in `[0,1]`; `enabled` defaults to true.
Zero weight and disabled modifiers preserve the exact base pose. Other weights
use the rig's existing shortest-arc normalized quaternion interpolation between
base and solved local rotations; partial weight need not reach the target.

The root, middle, and tip must be distinct `Joint` entities of the referenced
`Rig`, with direct root → middle → tip parent links. Any ancestors between root
and rig must also be joints of that rig. Two arms may share an unmoved torso,
but modifiers cannot share a chain root or move another chain's ancestors.
There are at most 32 modifiers per scene and 8 per rig.

The rig owner, its ancestors, and the sampled chain must have positive uniform
scale. A rig owner cannot itself descend from an animated joint. Nonuniform
scale and shear are rejected rather than approximated. The existing rig pose
bounds apply; each rest bone must be at least `0.0001` local units and sampled
bone lengths must be `0.0001..100000` rig-local units.

Target and pole need ordinary `Transform` components. Both must be outside the
referenced rig and outside every animated-joint hierarchy, preventing feedback
from solved poses. Their world positions are converted into rig-local space
when sampled; target and pole rotations have no effect. All modifiers' inputs
are collected before any solved joint is written.

## Reach, singularities, and output

For sampled bone lengths `a` and `b`, requested distance is clamped to
`[max(abs(a-b),0.0001), a+b]`. The solver preserves bone lengths. A coincident
target uses the base chain's direction, falling back to the first bone. A pole
whose projection onto the bend plane is shorter than `0.0001` uses the base bend
or a deterministic perpendicular axis. Near-antiparallel rotations retain their
small angular offset; only an exactly degenerate cross product uses a half-turn
fallback. Math follows the shared scalar/libm path.

`engine.two_bone_ik_state@1` is generated on the modifier entity:

| Field                          | Meaning                                                               |
| ------------------------------ | --------------------------------------------------------------------- |
| `sampled`                      | Complete `TwoBoneIk` configuration used for the sample; not a boolean |
| `sampled_tick`                 | Engine tick at sampling, before that tick completes                   |
| `target_in_rig`, `pole_in_rig` | Sampled points in rig-local coordinates                               |
| `tip_in_rig`                   | Resolved tip point after blending                                     |
| `error`                        | Rig-local distance from resolved tip to the requested target          |
| `clamped`                      | Requested distance was outside geometric reach                        |
| `singular`                     | Coincident target or collinear pole required fallback                 |

Points are finite and bounded to ±100000 per axis; error is bounded to 400000.
The flags describe geometry even when weight is zero or the modifier is
disabled. `clamped: false` does not promise zero error at partial weight.

## Sampling, controls, and saves

Playing rigs sample IK after each base pose update. Paused rigs retain the prior
sample: moving a target or editing weight/enabled is pending until resumed or
explicitly sampled with `sample_two_bone_ik(world, rig_uuid)`. This helper uses the
appropriate legacy or graph sampler without advancing its clock. Every solve
starts from reconstructed base animation, including an in-progress legacy
crossfade; previous IK rotations are never baked back into animation.

Put gameplay target/control updates before `features.rig` or
`features.animation_blend`, according to the rig's owner. A control followed by
ordinary playing advancement in the same tick will be sampled again. Pause first
when the explicit control result itself should remain visible.

For initialized rigs, legacy play/restart/seek requests prepare their candidate
playback and complete base-plus-IK sample before committing them. A rejected candidate preserves the
prior playback, joint transforms, and IK output. Existing control helpers may
first initialize a newly spawned rig; a subsequent rejected request does not
undo that lazy initialization. Invalid trusted game-system
edits return errors before joint writes; normal engine error quarantine still
applies and does not undo earlier arbitrary game-system writes.

Checkpoint admission reconstructs base animation, reapplies IK using the stored
sampled inputs, and compares all rig joint poses and modifier outputs exactly.
It does not skip solved joints. Live target/weight/enabled changes and later
ordinary owner motion can remain pending across a save. Structural reference
changes require resampling before a valid checkpoint. A newly inserted modifier
without output is pending and must leave the base pose untouched until sampled.

## Code and verification

- [Modifier, solver, schemas, validation](../../crates/engine_animation/src/ik.rs)
- [Legacy sampling and crossfades](../../crates/engine_animation/src/rig.rs)
- [Blend graph integration](../../crates/engine_animation/src/animation_blend.rs)
- [Minimal authored fixture and controls](../../crates/engine_features/examples/support/ik_demo.rs)
- [Behavior and tamper regressions](../../crates/engine_features/tests/ik.rs)

```sh
cargo test -p engine_features --test it --locked -- ik::
node crates/engine_features/examples/verify_ik.mjs
```

The conformance helper compares complete parsed native/Wasm catalogs, snapshots,
checkpoints, and restored continuation exactly for legacy and graph playback,
including pauses, target changes, fades, and singular fallback. It writes raw
outputs to `target/ik-conformance/` and a summary to
`target/ik-conformance.json`. These checks establish simulation behavior, not
browser rendering or artistic animation quality.

See [advanced animation](advanced-animation.md) for bounded motion warping, shared-body IK and explicit moving-surface foot anchors. Custom root-motion consumers use `resolved_root_motion_intent` after `features.motion_warp`; raw extraction remains in `RootMotionState`.
