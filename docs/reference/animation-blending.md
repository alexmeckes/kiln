# Animation blend graphs

For state-selected graphs, interruption, phase synchronization and explicit event sources, see the [unified controller](animation-controller.md).

`engine.animation_blend_graph@1` evaluates reusable pose graphs over an existing `engine.rig@1`. It supports named clip leaves, numeric 1D and explicitly triangulated 2D blend spaces, and masked override or additive layers. A moving lower body and an independently restarted upper-body action can share one rig, including imported skin joints. Ordinary rig playback and animation state machines remain available as alternative controllers.

Discover the exact registered fields with `engine schema` from the project directory. Graphs require `engine.animation_parameters@1`; blend and weight references must resolve to finite `Number` parameters. A graph owns its rig exclusively: `Rig.autoplay` must be null, and `engine.rig_state@1`, `engine.animation_machine@1` and its state are forbidden on that entity. Legacy `play_rig`, pause, resume, seek and sample helpers return an ownership error for graph rigs.

## Authored contract

This graph assumes rig clips `idle`, `run`, and `strike`, and joints named `spine`, `upper_arm`, and `hand`. The joint mask contains exact names; it does **not** implicitly include descendants.

```json
{
  "root": "output",
  "autoplay": true,
  "nodes": {
    "idle": { "kind": "clip", "clip": "idle" },
    "run": { "kind": "clip", "clip": "run" },
    "locomotion": {
      "kind": "blend_1d",
      "parameter": "speed",
      "samples": [
        { "position": 0, "node": "idle" },
        { "position": 1, "node": "run" }
      ]
    },
    "upper_action": { "kind": "clip", "clip": "strike" },
    "output": {
      "kind": "layer",
      "base": "locomotion",
      "overlay": "upper_action",
      "mask": ["spine", "upper_arm", "hand"],
      "mode": "override",
      "weight": { "kind": "parameter", "parameter": "action_weight" }
    }
  }
}
```

The parameters component could start as `{"values":{"speed":0,"action_weight":0}}`. A fixed layer weight instead uses `{"kind":"constant","value":0.5}`. Constants must be in `[0,1]`; parameter-driven layer weights clamp to that interval. Numeric parameters retain the existing ±10¹² limit.

A 1D node blends the two neighboring samples, clamps beyond its endpoint positions and selects exact authored endpoints. Translation and scale use linear interpolation. Rotation uses the existing shortest-hemisphere normalized quaternion interpolation. Every clip starts from the rig's local joint rest poses; a missing channel in an overlay therefore overrides that channel with rest pose. Use a narrow mask when only part of the skeleton should change. Nested layers evaluate in graph order; the outer layer applies last.

### Two-dimensional blend spaces

A `blend_2d` node names two distinct numeric parameters and an explicit
triangulation over its child samples. Authors and agents can inspect or change
this topology; the engine does not silently choose a different triangulation.
For example, this locomotion fan uses the center plus four directions:

```json
{
  "kind": "blend_2d",
  "parameters": ["strafe", "forward"],
  "samples": [
    { "position": [0, 0], "node": "idle" },
    { "position": [1, 0], "node": "right" },
    { "position": [0, 1], "node": "forward" },
    { "position": [-1, 0], "node": "left" },
    { "position": [0, -1], "node": "back" }
  ],
  "triangles": [
    [0, 1, 2],
    [0, 2, 3],
    [0, 3, 4],
    [0, 4, 1]
  ]
}
```

Indices address the `samples` array, not node-map ordering. Every child must be
distinct and every position unique. There are 3..16 samples and 1..32 triangles;
all samples must be used. Triangles must have counterclockwise winding and form
one connected, conforming triangulation of a **convex** polygon. Interior
samples and collinear boundary subdivisions are supported. Holes, disconnected
islands, nonconvex boundaries, duplicate faces, nonmanifold edges, crossings,
overlaps, T-junctions and unused samples are rejected before playback.

Coordinates are finite f32 values within ±1,000,000. To reject degenerate and
poorly conditioned faces, each triangle's twice signed area must exceed both
`1e-8` and `1e-8 * longest_edge_squared`. These are explicit admission limits,
not a tolerance used to accept overlapping geometry or loosen replay checks.
Geometry uses deterministic f64 arithmetic over those authored coordinates.
The existing numeric-parameter bound remains ±10¹², with at most 64 distinct
referenced parameter names per graph.

Inside the domain, a point uses its triangle's barycentric coefficients. Exact
sample positions return the child pose unchanged. Exact edges use the existing
two-pose interpolation in ascending sample-index order, including shared
interior edges. Outside the domain, the engine projects to the nearest point on
the outer boundary. Equal computed distances use lexicographic endpoint-index
order; canonical triangle order makes triangle-array permutations and cyclic
corner permutations behaviorally equivalent. Far-away parameter values use a
factored distance comparison so small differences are not lost in a common huge
squared-distance term.

The interior pose uses **cumulative pairwise interpolation in ascending authored
sample-index order**, skipping zero coefficients. Start with the first positive
child; for each next coefficient `w`, blend by `w / (accumulated_weight + w)`.
This shares the existing shortest-hemisphere normalized quaternion interpolation
and tends to the same pairwise blend as a third weight disappears. It avoids a
quaternion sum anchored to a vanishing third sample, which can introduce a large
edge discontinuity. This is not spherical barycentric interpolation or a claim
of constant angular speed. Reordering sample indices can change interior
rotations and should be treated as a semantic authoring change.

The state reports every local child coefficient, including zeros. Translation
root displacement and any scalar displacement passed through the same evaluator
use the identical selection and cumulative interpolation order. A changing
parameter changes motion weights; it never turns an absolute pose difference
into extracted motion. All leaves still advance once per tick, including
zero-weight children. Existing 1D and layer evaluation branches are unchanged.

### Additive layers

Use `"mode":"additive"` on the same layer shape to apply an overlay's difference from each masked joint's **authored local `Joint.rest` pose**. It is not relative to the overlay's first frame, the current base pose, or a world-space transform. Clips remain ordinary absolute local transforms; untracked channels sample rest and contribute no additive change.

For weight `w`, base pose `B`, overlay pose `O`, and rest pose `R`:

- Translation: `B.translation + w * (O.translation - R.translation)`.
- Scale, componentwise: `B.scale * lerp(1, O.scale / R.scale, w)`.
- Rotation: normalize `R` and `O`, compute the local delta `inverse(R.rotation) * O.rotation`, then postmultiply the normalized base rotation by a normalized identity-to-delta interpolation at `w`. This is normalized linear interpolation, not constant-angular-speed slerp. The delta chooses the shortest hemisphere; an exact 180° tie chooses the sign whose first nonzero `(w,x,y,z)` component is positive, so antipodal overlay/rest quaternions give the same result.

Weight zero returns the base pose unchanged, including its floating-point bits. An unchanged overlay channel preserves that base channel. The reference scale must satisfy the existing positive scale bounds; reflected/zero rest scales remain invalid. Every intermediate node and final pose must remain finite and within existing translation ±100,000, scale `[0.001,1000]` and unit-quaternion tolerance. Amplification outside those bounds returns a validation/runtime error; it is never silently clamped. Layer order matters for rotations and scale; the outer node applies last.

For example, retain the override `output` above and add a `lean` clip leaf plus an `additive_output` node with `base:"output"`, `overlay:"lean"`, `mask:["spine"]`, `mode:"additive"` and a parameter weight. Point `root` at `additive_output`. This adds a rest-relative lean over locomotion and the independent upper-body action without replacing their poses.

Validation rejects cycles, missing or unreachable nodes, duplicate sample children, unordered sample positions, missing clips/joints/parameters, wrong parameter types and conflicting controllers. Per rig: at most 64 nodes, 32 clip leaves, depth 16 (including the leaf), 16 samples per 1D or 2D node, 32 triangles per 2D node, 64 distinct numeric parameters, and 128 unique joint names per layer. Sample positions must be finite within ±1,000,000. Existing limits of 32 rigs per scene, 128 joints per rig, 131,072 keys per rig and the 8 MiB scene input cap still apply. The schema catalog describes these constraints; it is not presented as a complete JSON Schema interpreter.

## Playback and observations

The named `features.animation_blend` system runs after `features.animation` and before `features.rig`. Game systems that set parameters or restart action clips should order before `features.animation_blend`. The rig system skips graph-owned rigs. Joint transforms feed the existing hierarchy and skin presentation; no second pose implementation exists in the renderer.

Each leaf has its own integer fixed-tick clock. All leaves advance once per tick even at zero weight. A shared DAG leaf advances and samples once; two different leaves referencing the same clip have independent clocks. Loops wrap at duration, while one-shots hold the endpoint. Clips of different durations are **not** phase synchronized. The graph remains playing when one-shots finish so other leaves and parameter blending continue.

**Graph playback emits no rig marker, loop or finished events.** This applies to positive and zero weights and shared leaves alike. Local layer weights do not define a unique gameplay-event contribution. Games should express action timing explicitly in their own state; ordinary Rig/AnimationMachine marker behavior is unchanged.

`engine.animation_blend_state@1` is registered, serialized state:

| Field                | Meaning                                                                                                                                                                                                                                                                                                   |
| -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `playing`            | Whether clocks advance and live parameters are sampled each tick.                                                                                                                                                                                                                                         |
| `clips`              | Every clip leaf node ID → `{clip, position_ticks, cycles}`.                                                                                                                                                                                                                                               |
| `sampled_parameters` | Referenced numeric values used for the current pose. Later live edits remain pending until sampling.                                                                                                                                                                                                      |
| `weights`            | Every nonleaf node ID → child ID → local weight, including zero weights. Override layers report base `1-w` and overlay `w`; additive layers report base `1` and overlay `w` (their sum need not equal one). These coefficients apply only inside the mask; they are not global skeleton or event weights. |
| `sampled_tick`       | World tick at sampling; systems observe the tick at the start of a fixed update.                                                                                                                                                                                                                          |

The complete snapshot contains these observations and all joint transforms. Checkpoint restore validates exact leaf identity, clip times, reported weights and the evaluated local pose, using the checkpointed sampled parameters. A paused graph may validly have newer live parameters than its last sampled pose. A graph spawned after the graph system is a valid pending initialization; it acquires clocks and samples on the next update. No clocks or pose cache are hidden outside registered state.

Public Rust helpers accept `(&mut EngineWorld, rig_entity_id)`:

- `pause_blend_graph` and `resume_blend_graph` freeze/resume the entire graph.
- `sample_blend_graph` samples current parameters without advancing clocks, including while paused.
- `reset_blend_graph` resets every leaf clock and applies the graph's autoplay setting; use after structural graph/clip changes.
- `seek_blend_graph(..., elapsed_tick)` seeks all leaves: loops use modulo plus cycle count, one-shots clamp. It preserves playing.
- `restart_blend_clip(..., leaf_node_id)` restarts only that leaf, preserving the other clocks and playing state.

Seek, sample, reset and restart immediately resample using current parameters and emit no events. A control called before the update is followed by the ordinary one-tick advance if playing. Existing valid state is preserved at startup and on restore. Direct conflicting joint writes after graph sampling fail runtime validation instead of silently desynchronizing the pose. Mutable clip keys, rest poses and timer bounds are checked before sampling/arithmetic, so malformed live graph inputs return errors instead of reaching unchecked interpolation. Returned system errors retain the engine's normal fault/quarantine policy.

## Verification and limits

The fixture in [`blend_demo.rs`](../../crates/engine_features/examples/support/blend_demo.rs) demonstrates lower-body locomotion plus a hand-only action, with a second fixture adding rest-relative translation, rotation and scale over that override graph. Run:

```sh
cargo test -p engine_features --test it --locked -- animation_blend:: blend_2d::
node crates/engine_features/examples/verify_animation_blend.mjs
```

The conformance helper builds a native executable and Wasm module and compares their entire parsed results: catalogs, 14 complete snapshots across existing override/additive fixtures, and nine complete 2D blend snapshots/checkpoints plus exact continuation to tick 80. The 2D workload crosses vertices, triangle interiors and outside boundaries, extracts root displacement, and exercises pause, sample, seek and independent clip restart. Its summary is written to `target/animation-blend-conformance.json`; complete comparison payloads are retained as `target/animation-blend-native.json` and `target/animation-blend-wasm.json`. Integration tests also cover malformed graphs, typed references, controller conflicts, zero-weight/shared-leaf marker suppression, late spawning, nonidentity rest transforms, antipodal/180° rotation stability, exact zero-weight preservation, numeric amplification limits and re-signed checkpoint tampering.

The 2D tests additionally cover malformed topology, the conditioning limit, canonical shared-edge selection, near-edge quaternion continuity, extreme parameter projection, the parameter-name cap, invalid live edits, paused pending controls and re-signed state tampering. The geometry helper is [animation_blend_space.rs](../../crates/engine_animation/src/animation_blend_space.rs); the reusable fixture is [blend_2d_demo.rs](../../crates/engine_features/examples/support/blend_2d_demo.rs).

The [unified controller](animation-controller.md) supplies graph states and explicit phase synchronization. [Animation modifiers](animation-modifiers.md) add explicit conditioned event streams, sampled foot planting and orientation constraints. Motion warping remains unsupported. [Root motion](root-motion.md), [two-bone IK](ik.md) and [retargeting](retargeting.md) are separate opt-in contracts. Blend spaces do not change imported clip data or claim a visual quality/performance benchmark.
