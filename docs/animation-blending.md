# Animation blend graphs

`engine.animation_blend_graph@1` evaluates reusable pose graphs over an existing `engine.rig@1`. It supports named clip leaves, numeric 1D blend spaces, and masked override or additive layers. A moving lower body and an independently restarted upper-body action can share one rig, including imported skin joints. Ordinary rig playback and animation state machines remain available as alternative controllers.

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

### Additive layers

Use `"mode":"additive"` on the same layer shape to apply an overlay's difference from each masked joint's **authored local `Joint.rest` pose**. It is not relative to the overlay's first frame, the current base pose, or a world-space transform. Clips remain ordinary absolute local transforms; untracked channels sample rest and contribute no additive change.

For weight `w`, base pose `B`, overlay pose `O`, and rest pose `R`:

- Translation: `B.translation + w * (O.translation - R.translation)`.
- Scale, componentwise: `B.scale * lerp(1, O.scale / R.scale, w)`.
- Rotation: normalize `R` and `O`, compute the local delta `inverse(R.rotation) * O.rotation`, then postmultiply the normalized base rotation by a normalized identity-to-delta interpolation at `w`. This is normalized linear interpolation, not constant-angular-speed slerp. The delta chooses the shortest hemisphere; an exact 180° tie chooses the sign whose first nonzero `(w,x,y,z)` component is positive, so antipodal overlay/rest quaternions give the same result.

Weight zero returns the base pose unchanged, including its floating-point bits. An unchanged overlay channel preserves that base channel. The reference scale must satisfy the existing positive scale bounds; reflected/zero rest scales remain invalid. Every intermediate node and final pose must remain finite and within existing translation ±100,000, scale `[0.001,1000]` and unit-quaternion tolerance. Amplification outside those bounds returns a validation/runtime error; it is never silently clamped. Layer order matters for rotations and scale; the outer node applies last.

For example, retain the override `output` above and add a `lean` clip leaf plus an `additive_output` node with `base:"output"`, `overlay:"lean"`, `mask:["spine"]`, `mode:"additive"` and a parameter weight. Point `root` at `additive_output`. This adds a rest-relative lean over locomotion and the independent upper-body action without replacing their poses.

Validation rejects cycles, missing or unreachable nodes, duplicate sample children, unordered sample positions, missing clips/joints/parameters, wrong parameter types and conflicting controllers. Per rig: at most 64 nodes, 32 clip leaves, depth 16 (including the leaf), 16 samples per 1D node and 128 unique joint names per layer. Sample positions must be finite within ±1,000,000. Existing limits of 32 rigs per scene, 128 joints per rig, 131,072 keys per rig and the 8 MiB scene input cap still apply. The schema catalog describes these constraints; it is not presented as a complete JSON Schema interpreter.

## Playback and observations

The named `features.animation_blend` system runs after `features.animation` and before `features.rig`. Game systems that set parameters or restart action clips should order before `features.animation_blend`. The rig system skips graph-owned rigs. Joint transforms feed the existing hierarchy and skin presentation; no second pose implementation exists in the renderer.

Each leaf has its own integer fixed-tick clock. All leaves advance once per tick even at zero weight. A shared DAG leaf advances and samples once; two different leaves referencing the same clip have independent clocks. Loops wrap at duration, while one-shots hold the endpoint. Clips of different durations are **not** phase synchronized. The graph remains playing when one-shots finish so other leaves and parameter blending continue.

**Graph playback emits no rig marker, loop or finished events.** This applies to positive and zero weights and shared leaves alike. Local layer weights do not define a unique gameplay-event contribution. Games should express action timing explicitly in their own state; ordinary Rig/AnimationMachine marker behavior is unchanged.

`engine.animation_blend_state@1` is registered, serialized state:

| Field | Meaning |
| --- | --- |
| `playing` | Whether clocks advance and live parameters are sampled each tick. |
| `clips` | Every clip leaf node ID → `{clip, position_ticks, cycles}`. |
| `sampled_parameters` | Referenced numeric values used for the current pose. Later live edits remain pending until sampling. |
| `weights` | Every nonleaf node ID → child ID → local weight, including zero weights. Override layers report base `1-w` and overlay `w`; additive layers report base `1` and overlay `w` (their sum need not equal one). These coefficients apply only inside the mask; they are not global skeleton or event weights. |
| `sampled_tick` | World tick at sampling; systems observe the tick at the start of a fixed update. |

The complete snapshot contains these observations and all joint transforms. Checkpoint restore validates exact leaf identity, clip times, reported weights and the evaluated local pose, using the checkpointed sampled parameters. A paused graph may validly have newer live parameters than its last sampled pose. A graph spawned after the graph system is a valid pending initialization; it acquires clocks and samples on the next update. No clocks or pose cache are hidden outside registered state.

Public Rust helpers accept `(&mut EngineWorld, rig_entity_id)`:

- `pause_blend_graph` and `resume_blend_graph` freeze/resume the entire graph.
- `sample_blend_graph` samples current parameters without advancing clocks, including while paused.
- `reset_blend_graph` resets every leaf clock and applies the graph's autoplay setting; use after structural graph/clip changes.
- `seek_blend_graph(..., elapsed_tick)` seeks all leaves: loops use modulo plus cycle count, one-shots clamp. It preserves playing.
- `restart_blend_clip(..., leaf_node_id)` restarts only that leaf, preserving the other clocks and playing state.

Seek, sample, reset and restart immediately resample using current parameters and emit no events. A control called before the update is followed by the ordinary one-tick advance if playing. Existing valid state is preserved at startup and on restore. Direct conflicting joint writes after graph sampling fail runtime validation instead of silently desynchronizing the pose. Mutable clip keys, rest poses and timer bounds are checked before sampling/arithmetic, so malformed live graph inputs return errors instead of reaching unchecked interpolation. Returned system errors retain the engine's normal fault/quarantine policy.

## Verification and limits

The fixture in [`blend_demo.rs`](../crates/engine_features/examples/support/blend_demo.rs) demonstrates lower-body locomotion plus a hand-only action, with a second fixture adding rest-relative translation, rotation and scale over that override graph. Run:

```sh
cargo test -p engine_features --test animation_blend --locked
node crates/engine_features/examples/verify_animation_blend.mjs
```

The conformance helper builds a native executable and Wasm module, compares their entire parsed results (catalog and 14 complete snapshots across override and additive fixtures), and tests checkpoint continuation through pause, seek and independent clip restart. Its summary is written to `target/animation-blend-conformance.json`. Integration tests also cover malformed graphs, typed references, controller conflicts, zero-weight/shared-leaf marker suppression, late spawning, nonidentity rest transforms, antipodal/180° rotation stability, exact zero-weight preservation, numeric amplification limits and re-signed checkpoint tampering.

This is bounded 1D pose composition, not a complete character animation stack. 2D blend spaces, state-machine transitions between graphs, event contribution/merging, phase synchronization, IK/foot planting, motion warping and skeleton retargeting remain unsupported. Translation-only graph root motion is a separate opt-in contract; it does not add automatic body movement or rotational extraction. It does not change imported clip data or claim a visual quality/performance benchmark.
