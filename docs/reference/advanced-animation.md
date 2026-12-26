# Motion warping, shared-body IK and surface feet

These opt-in `FeaturesPlugin` components extend the existing animation sampling
and checkpoint contracts. They are generic engine capabilities with explicit
budgets. Author through guarded scene operations; discover their exact registered
contracts with `engine discover`. The engine-only fixture is
`crates/engine_physics/examples/advanced_animation.rs`.

## Motion warping

Add `engine.motion_warp@1` to a graph/controller rig with planar `RootMotion`
(axes `[true,false,true]`). Its external target UUID supplies a world position and
Y heading. Both composed frames must be positive uniform, affine and world-Y-up.
The component contains:

```json
{
  "target":"89000000-0000-4000-8000-000000000021",
  "generation":0,
  "duration_ticks":40,
  "expected_translation":[2,0,0],
  "expected_yaw":0,
  "max_translation_correction":0.04,
  "max_yaw_correction":0.02,
  "enabled":true
}
```

Provide the expected **total unwarped travel** for the complete window, in its
initial rig frame, and expected total yaw in radians. Each advancing sample
predicts remaining unwarped travel and spreads endpoint error over the remaining
ticks. Correction is bounded independently to 0..100 world units/tick and 0..π
radians/tick. Turn correction requires yaw extraction. The complete intent must
also fit the character motor's speed/displacement bounds. Invalid oversized
requests fail normally; caps do not bypass the motor contract.

At most 16 warp rigs are admitted per scene. The window lasts 1..3600 advancing samples. Paused/explicitly resampled root output
never advances it or invents travel. On completion, raw root intent resumes. Change
`generation` to restart or change configuration, including `enabled:false` to
cancel correction. Target transforms may move without restarting. The generation
is not required to be monotonic, but must differ from the last sampled generation.

`features.motion_warp` runs after animation. `RootMotionState` remains the raw
extractor output. `resolved_root_motion_intent`, the parent/world conversion
helpers, the nonphysical parent-transform proposal and `PhysicsRootMotionPlugin`
use the corrected intent. Custom movement consumers must run after
`features.motion_warp` and consume once per fixed tick. Only the physical motor
moves a bound capsule. A wall may prevent arrival; there is no teleport or stored
blocked-motion debt. `MotionWarpState` reports the sampled pre-movement endpoint
error, applied correction, cap flag, window progress and resolved local intent.

State retains raw source, pre-movement rig/target frames and prior progress.
Restore replays the reduction exactly and the physics bridge compares corrected
intent with its motor receipt. Dormancy rebases producer ticks and freezes window
progress. These checks establish internal consistency, not historical authenticity.
No automatic clip-event windows, obstacle planning, vertical warp or full XYZ
orientation correction are included.

## Shared-body IK

`engine.full_body_ik@1` goes on one modifier entity per rig. Set `rig`, a direct-child
`root_joint`, `iterations` (1..16), `max_root_offset` (0..10 rig units), `enabled`,
and 1..8 ordered effectors. Each effector specifies a direct root-to-tip `chain`
of 2..16 joint UUIDs, an external target transform UUID and a `weight` in 0..1.
There are at most eight such rigs per scene. Tips must be distinct; shared torso
and root joints are allowed. All chain bones have nonzero rest length and positive
uniform transforms.

The fixed-budget CCD solve starts from fresh base animation, visits effectors in
authored order and rotates each chain from its distal joint to its root. An
optional bounded root-joint offset distributes the shared residual. It never moves
the rig owner or a physical body and does not stretch bones. Competing/unreachable
constraints may remain unsatisfied; `FullBodyIkState` exposes each final tip,
residual error and root offset. This is a positional multi-effector solver, with
no physical balance, anatomy inference or automatic contacts.

A rig cannot combine this solver with `TwoBoneIk`/foot planting. Subsequent
orientation constraints may rotate tips, but cannot rotate ancestors of any
positional effector. Paused rigs retain their sampled targets and pose. Use
`sample_pose_modifiers(world, rig)` for an explicit sample without advancing
animation. Binding changes require a new sample; numeric controls and external
target edits may remain pending. Saved samples replay from reconstructed base
animation and compare every solved pose and output exactly.

## Feet attached to moving surfaces

On a `FootPlant`/`TwoBoneIk` modifier, add:

```json
{"engine.foot_plant_surface@1":{"surface":"79000000-0000-4000-8000-000000000024"}}
```

The surface is an explicit external nonanimated Transform hierarchy with positive
uniform scale. Initial world contact is captured in surface-local coordinates.
Each subsequent pose sample transforms the same local anchor by the current
surface frame. Translating and rotating surfaces are supported; surface switches
reacquire. Existing release/fade/generation controls still apply, and paused poses
retain their saved surface sample. Saves retain the sampled surface frame and
local anchor so restoration does not read a later live transform.

A physics integration must supply contact and update the surface before animation
samples it. The optional [character environment adapter](character-environment.md)
provides automatic probes, normal alignment and bounded capsule balance through
a separate collider-local anchor contract. This does not add automatic ground queries, normal alignment or
balance, nor does it carry the character's physical body.

## Keyframe pruning and compact binary `.rig` v2 (`KRIG2`)

External content-addressed rig clip banks (`engine.rig@1` `clips_asset`) accept
both legacy v1 JSON (`engine-rig-clips` v1) and the compact binary v2 format
(`KRIG2`). `parse_rig_clips_asset(bytes)` inspects the leading 5-byte magic
(`b"KRIG2"`) and dispatches transparently so scene hydration, validation, and
admission remain 100% backwards-compatible.

### Deterministic error-bounded keyframe pruning

Before binary encoding (or directly on baked 60 Hz glTF transform tracks via
`engine_assets::reduce_baked_transform_track`), tracks can be reduced with
`compress_rig_clips_asset` / `reduce_transform_track` and `RigCompressConfig`:

- `translation_tolerance`: default `0.0005` (0.5 mm Euclidean error)
- `rotation_tolerance_rad`: default `0.0008726646` (≈ 0.05° angular error)
- `scale_tolerance`: default `0.0005`

Tracks whose keys all remain within tolerance of tick `0` collapse to a single
constant key at tick `0`. Animated tracks are reduced via iterative
Ramer-Douglas-Peucker midpoint splitting using deterministic `libm`-only math
(linear interpolation for translation/scale; shortest-arc `libm` slerp and
runtime nlerp for rotation), preserving endpoints and guaranteeing every
original tick reconstructs within tolerance.

### `KRIG2` binary layout (little-endian)

1. **Header (14 bytes):** `b"KRIG2"` magic (5 B), `version: u8 = 2`,
   `flags: u16 = 0`, `clip_count: u16` (`1..=32`), `string_table_len: u32`.
2. **Deduplicated string table:** `string_count: u16` followed by length-prefixed
   UTF-8 names shared across all clips, joints, and markers.
3. **Clips:** `name_idx: u16`, `duration_ticks: u32`, `looped: u8`, compact
   markers (`u16` ticks when `duration_ticks <= 65535`, `u32` otherwise), and
   `track_count: u16`.
4. **Tracks:** `joint_name_idx: u16`, `property: u8` (`0` translation, `1`
   rotation, `2` scale), `track_flags: u8` (`0x01` constant, `0x02` `u32`
   ticks), `key_count: u32`, optional tick array (omitted for constant tracks;
   `u16` ticks when clip duration fits in `u16`), and quantized values:
   - **Rotation:** Smallest-three 48-bit quantization (6 bytes/key). Drops the
     largest magnitude component index `k in 0..4` with canonical positive sign
     (`q` or `-q`), quantizes the remaining three components in
     `[-1/sqrt(2), +1/sqrt(2)]` to signed 15-bit integers (`[-16383, 16383]`),
     and packs `(k: 2 | a: 15 | b: 15 | c: 15)` little-endian. Decoding
     reconstructs `d = libm::sqrtf((1.0 - a*a - b*b - c*c).max(0.0))` and
     normalizes.
   - **Translation / Scale:** Constant tracks store raw `[f32; 3]` once (12 B).
     Animated tracks store a `[f32; 3]` `min` + `[f32; 3]` `extent` header
     followed by 16-bit range-quantized `[u16; 3]` keys (6 bytes/key). The
     encoder returns `RigEncodeError::QuantizationTolerance` if any key would
     reconstruct with a Euclidean error above the larger of the configured and
     default tolerance; there is no raw-float animated track.

`encode_rig_clips_v2_with_stats` returns `(Vec<u8>, RigCompressStats)` with
`raw_json_bytes`, `binary_v2_bytes`, `compression_ratio`, `keys_before`,
`keys_after`, and `constant_tracks_collapsed`. Decoding enforces strict byte,
UTF-8, index, float finiteness, and `MAX_RIG_CLIPS_ASSET_BYTES` / `MAX_RIG_KEYS`
bounds before validating the decoded clip bank.

### Automatic export repacking and browser hydration

- **Export (`kiln export` / `engine_cli_export::rig_pack`):** Durable exports
  automatically re-pack legacy v1 JSON `.rig` clip banks into content-addressed
  `KRIG2` binary `.rig` assets, rewrite `engine.rig@1.clips_asset` references in
  the exported `scene.json` / `world.json`, and update `assets.index.json` and
  `export-manifest.json` SHA-256 hashes while leaving source scenes on disk
  untouched. Assets that already begin with `KRIG2` pass through unchanged, as
  do v1 banks that exceed the `KRIG2` quantization tolerance.
- **Browser & Wasm hydration (`web/player-runtime.js`, `engine_web`):**
  `hydrateRigClips` inspects the leading 5-byte `KRIG2` magic on fetched
  content-addressed `.rig` bytes and decodes `KRIG2` directly in pure JavaScript
  (`decodeKrig2RigClips`) before Wasm initialization completes, while falling
  back transparently to v1 JSON `.rig` banks. Wasm callers can also invoke
  `decode_rig_clips_v2_json(bytes)` directly.

## Deterministic distance-based animation LOD (`engine.animation_lod@1`)

`AnimationLodPlugin` contracts (`engine.animation_lod@1`,
`engine.animation_lod_state@1`, and the `engine.animation_lod_focus@1` resource)
are registered and validated by default in `FeaturesTypesPlugin`,
`FeaturesPlugin`, `AnimationTypesPlugin`, and `AnimationPlugin`.

- Rigs **without** `engine.animation_lod@1` have zero behavior change and always
  evaluate at full fidelity every tick.
- Opt-in rigs with `engine.animation_lod@1` decimate pose evaluation and skip
  secondary IK/foot-plant/constraint solvers based on deterministic squared
  distance to `AnimationLodFocus` (with hysteresis and FNV-1a UUID cadence
  staggering), while advancing clip clocks every tick.
  A rig drops a tier beyond `threshold + hysteresis` and regains it within
  `threshold - min(hysteresis, threshold / 2)`.
- Games can populate `AnimationLodFocus` manually or call
  `engine_runtime::sync_animation_lod_focus_from_players(world)`, which updates
  focus points deterministically from active `NetworkOwner` entities (falling
  back to `FollowCamera` targets or `game.player@1`) and is a no-op when no
  `AnimationLod` components exist in the world.

## Scene-driven GPU VAT crowds (`engine.vat_crowd@1` and `KVAT1`)

Large animated character crowds can be authored declaratively with the built-in
`engine.vat_crowd@1` component (`requires: ["engine.transform3d@1"]`) backed by
a content-addressed binary `.vat` (`KVAT1`) Vertex Animation Texture atlas:

```json
{
  "atlas_asset": "<64-char lowercase SHA-256>",
  "cast_shadows": true,
  "instances": [
    {
      "translation": [0, 0, 0],
      "rotation": [0, 0, 0, 1],
      "scale": [1, 1, 1],
      "clip_index": 0,
      "phase": 0.25,
      "speed": 1.0,
      "tint": [1, 1, 1, 1],
      "visible": true
    }
  ]
}
```

- **Bounds & validation:** Each crowd entity admits up to `16,384` instances
  (at most `32` crowd entities and `65,536` total instances per scene). All
  transforms, unit quaternions, positive scales, phases, playback speeds, and
  tints validate deterministically via `libm`-only math and participate in
  `canonical_hash` and incremental `OnDemandPresentation` (reusing buffers in
  place with zero steady-state allocations when unchanged).
- **Binary `.vat` format (`KVAT1`):** `encode_vat_atlas_v1` /
  `decode_vat_atlas_v1` in `engine_render::vat` pack the 32-byte `KVAT1` header
  (magic `b"KVAT1"`, version `1`, `Rgba32Float`/`Rgba16Float` precision, atlas
  dimensions, vertex/index/row/clip counts), packed clip descriptors (`name`,
  `row_offset`, `frame_count`, `fps`, `looping`), bind-pose `VatGpuVertex`
  array, `u32` triangle indices, and raw RGBA32F or IEEE-754 RGBA16F texels.
  Decoding strictly rejects truncated, oversized (`> 64 MiB`), out-of-bounds,
  trailing, or non-finite (`NaN`/`Inf`) payloads without panicking.
- **`SceneRenderer` integration:** Upload `.vat` bytes via
  `SceneRenderer::load_vat_atlas(id, bytes)` and query unloaded dependencies via
  `SceneRenderer::missing_vat_assets(entities)`. Each visible crowd entity whose
  atlas is loaded streams its per-instance `VatCrowdInstance` table into pooled
  GPU buffers and draws in **1 instanced draw call** inside both the opaque
  color pass and the directional shadow pass via `VatCrowdPipeline`. Telemetry
  is exposed additively under `capabilities_json()["vat_crowds"]` (`supported`,
  `format`, `loaded_atlases`, `last_draws`, `last_instances`,
  `last_shadow_draws`, `last_shadow_instances`).

## Verification

```sh
cargo test -p engine_features --test it --locked -- advanced_animation:: ik:: animation_modifiers:: root_motion:: dormancy::
cargo test -p engine_physics --test it --locked -- motion_warp:: root_motion_character::
node scripts/check-advanced-animation.mjs test-results/NEW-ANIMATION-PROOF
```

The proof reuses the SDK native-dev and release-Wasm caches and requires 12 GiB
free. It writes `native.json`, `wasm.json` and `report.json` to a fresh output
directory. It compares complete snapshots, checkpoints and save continuations
for body rigs and graphs, moving surfaces, paused targets, capped or blocked
warp and physical receipts. These checks cover simulation only.
