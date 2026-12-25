# Animation events, pose modifiers and morph weights

These are reusable engine contracts. Register `FeaturesPlugin` for runtime
sampling or `FeaturesTypesPlugin` for source validation. Discover components with
`engine discover` or `engine schema`; publish authored changes using the scene's
original revision/catalog guards. Pose and weight output is ordinary registered
state, available to inspectors, scenarios and checkpoints.

## Events across blending

Unified animation-controller states accept `events.kind:"sources"` in addition
to the existing `none` and single `leaf` policies:

```json
{
  "kind": "sources",
  "sources": [
    {"leaf": "walk", "condition": {"parameter":"speed","op":"le","value":0.5}},
    {"leaf": "run", "condition": {"parameter":"speed","op":"gt","value":0.5}},
    {"leaf": "upper_action", "condition": {"parameter":"attacking","op":"eq","value":true}}
  ],
  "deduplicate_markers": true
}
```

Use 1..8 distinct leaf IDs in that state's graph. Conditions read the same typed
sampled parameters as the controller decision. A null condition admits the leaf
unconditionally. Pose weights and layer masks never implicitly choose events;
write an explicit condition when crossing a blend threshold should change the
source. Standalone graphs still emit no markers.

Streams are visited in authored source order. Each stream retains chronological
crossed-tick order, authored same-tick marker order, endpoint/zero/loop seam order
and the existing bounded synchronized-clock traversal. With deduplication enabled,
the first marker of a given name wins within that controller sample; loop and
finished records remain distinct per leaf. This is name-based per-sample merging,
not an estimate of physical footfall coincidence. At most 256 records may be
produced per sample; exceeding the bound is an error, never truncation.

State transitions retain the destination-only event policy. Frozen outgoing poses
have no advancing source clock and emit no events. Pause, seek and explicit sample
remain silent. `AnimationControllerState.events` records leaf, clip, kind, tick,
cycle and marker. Checkpoint restoration reconstructs both admission conditions
and exact emitted records.

## Sampled foot planting

Put `engine.foot_plant@1` on an existing `engine.two_bone_ik@1` modifier entity:

```json
{"contact":[1.2,0.1,-0.5],"generation":0,"blend_ticks":6}
```

A preceding system supplies a **world-space contact point**. The first contact
captures a fixed world anchor. Later contact positions do not slide it. Increment
`generation` to reacquire immediately; set `contact:null` to release. The integer
`blend_ticks` clock fades the IK influence into and out of the planted pose;
zero means immediate capture/release. Configuration changes to blend duration
also begin a fresh acquisition. Multiple explicit samples in one tick do not
advance a fade twice. Paused rigs preserve the old sample until resumed or sampled
explicitly. Animation LOD skips the solvers below the `Full` tier: a rig that plays
there loses its plants, and its return to `Full` begins a fresh acquisition even
if the rig has stopped meanwhile. A rig that stays paused keeps them.

Each sample converts the captured anchor using the current rig frame and scales
that modifier's IK weight by the plant strength. An unplanted foot contributes
zero positional IK, so the base animation owns the chain again. The existing
solver preserves bone length and reports reach/clamping/error. A moving owner can
therefore leave the requested anchor unreachable; there is no hidden teleport,
pelvis correction or stretching.

`FootPlantState` records the sampled contact/generation, anchor, integer strength,
derived blend weight, original IK weight, captured rig frame and rig-space target.
Restore derives the target/weight and replays IK exactly. External target or owner
changes after a sample remain pending. `sample_pose_modifiers(world, rig_uuid)`
reconstructs the appropriate base animation before sampling; the existing
`sample_two_bone_ik` helper delegates to it.

This layer deliberately has no physics dependency. A physics integration supplies
contact intent before animation; no render frame or asynchronous ray result can
change simulation. Anchors default to world space. Optional `FootPlantSurface` attaches the local
anchor to an explicit moving surface; see [advanced animation](advanced-animation.md).
Contact normals and physical balance are not solved here.

## Joint orientation constraints

`engine.joint_constraint@1` lives on a modifier entity and references canonical
rig/joint UUIDs. It supports concrete bounded solvers:

- `aim`: rotate a joint-local unit `axis` toward an external target's world point.
- `copy_rotation`: copy an external target's world orientation into joint-local space.
- `rotation_limit`: clamp the XYZ Euler angles of `inverse(rest.rotation) * local.rotation`
  between authored `minimum` and `maximum` vectors in radians, each within ±π.

```json
{
  "rig":"79000000-0000-4000-8000-000000000001",
  "joint":"79000000-0000-4000-8000-000000000004",
  "order":10,
  "kind":{"kind":"copy_rotation","target":"79000000-0000-4000-8000-000000000005"},
  "weight":1.0,
  "enabled":true
}
```

The full sample order is base animation → root-motion stripping → positional IK
(including foot locks) → orientation constraints. Constraints run by `(order, UUID)`.
All external targets are captured before constraint solving. Zero weight or a
disabled constraint preserves the incoming pose exactly. Aim at a coincident point
also preserves the incoming rotation. Partial influence uses the existing normalized
shortest-arc quaternion interpolation. Tip orientation constraints preserve the
positional IK endpoint; constraints on an IK root, middle or their ancestors are
rejected because they would undo the positional result.

Targets must be outside animated-joint hierarchies. Rig/target ancestry and sampled
joint chains require positive uniform scale. At most 32 constraints may address one
rig and 128 may exist in a scene. Targets participate in prefab UUID remapping.
Limits use the explicit XYZ Euler branch; they are not swing/twist anatomical limits,
a general constraint graph or collision avoidance. An aim constraint can be followed
by a rotation limit using a greater `order` on the same joint.

`JointConstraintState` stores sampled configuration, target position/orientation,
input/output local rotation, constrained flag and sample tick. Restore replays the
ordered solvers from the unsolved base pose and compares observations and joint
poses exactly. Live weights/limits/targets can be pending while paused; structural
binding/order changes require a new sample. Crossfades retain the pre-modifier pose.

## Morph targets and fixed-tick playback

Shared GLB import accepts up to 32 targets per primitive and two million target
vertices per asset. Every primitive of a mesh has the same target count. Position,
normal and tangent deltas remain mesh-local; node weights override mesh defaults.
Missing delta channels become zero arrays. Default/animated weights lie in `[-8,8]`
and are neither normalized nor silently clamped. STEP, LINEAR and CUBICSPLINE scalar
weight channels are baked at 60 Hz alongside transform tracks, including endpoints.
The shared one-million baked-sample budget counts each scalar weight.

`engine.morph_weights@1` supplies `{weights:[...]}` on a mesh selecting an explicit
source `node_index`. The vector must exactly match that node's source target order
and count. Project asset validation checks that match. `engine_assets::morph_vertices`
adds source-ordered deltas before skinning and normalizes nonzero affected normal/
tangent vectors. Zero weights preserve source vertex bits. Invalid deformations
return an error rather than producing unbounded positions or singular normals.
Bounds, picking and GPU presentation consume the same deformed geometry.

`engine.morph_animation@1` adds named clips, authored `rest_weights`, and optional
`autoplay` to the same mesh entity:

```json
{
  "rest_weights":[0,0],
  "autoplay":"expression",
  "clips":{
    "expression":{"duration_ticks":30,"looped":true,"keys":[
      {"tick":0,"value":[0,0]},
      {"tick":15,"value":[0.8,0.2]},
      {"tick":30,"value":[0,0]}
    ]}
  }
}
```

Keys interpolate linearly; imported clips retain every baked tick so source STEP
and cubic behavior is preserved. There are 1..32 clips/targets, at most 36,001 keys
per clip and 131,072 scalar keys per component. Clip durations are 1..216,000 ticks.
The scene input cap remains independent.

Use `play_morph_animation(world,id,clip,fade_ticks,restart)`,
`pause_morph_animation`, `resume_morph_animation`, and `seek_morph_animation`.
A fade freezes its source weights; interruptions start from the evaluated current
weights and never accumulate a previously applied delta. `MorphAnimationState`
stores the clock, cycle count, frozen fade and sample tick. Restore derives and
compares `MorphWeights` exactly. Rejected clip/seek requests preserve existing state.

Morph playback has an **explicit independent clock**, updated by
`features.morph_animation`. Character preparation preserves selected clip aliases,
loop settings and autoplay on each mesh with morph targets. Initial rig and morph
playback start together, but later rig/controller transitions do not implicitly
control facial clips. Coordinate those explicit APIs in an application system when
shared state transitions are intended. Retargeting transfers transform channels;
source facial weights are not mapped onto a different target's morph topology.

## Verification

```sh
cargo test -p engine_assets --locked
cargo test -p engine_features --test it --locked -- animation_controller:: animation_modifiers:: morph_animation:: ik::
cargo test -p engine_cli --test it --locked -- characters::
node crates/engine_assets/examples/verify_characters.mjs
node crates/engine_features/examples/verify_animation_expansion.mjs
```

The independent conformance helper compares complete native/Wasm catalogs,
snapshots and checkpoints for legacy/graph foot locking, paused pending controls,
orientation constraints, morph crossfades and conditional merged event streams,
including exact saved continuation. It retains results under
`target/animation-expansion-conformance/`. Renderer/browser verification is separate;
these numerical checks do not establish artistic animation quality.
The asset helper additionally compares imported STEP/LINEAR/CUBICSPLINE morph
weights and every resulting deformed vertex, including normal/tangent normalization,
alongside its character import fixtures. It requires the repository's existing
`test-assets/characters` sources and writes `target/character-parser-conformance.json`.
