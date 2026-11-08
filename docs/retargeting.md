# Explicit animation retarget preparation

`engine_character` supports `operation:"retarget"` through the existing CLI,
HTTP and MCP character operation. It transfers selected source animation channels
onto an explicitly mapped target skeleton and returns a complete authored target
fragment. It never edits a scene, changes a mesh, rewrites inverse bind matrices,
or guesses joint correspondence from names. The separate [automatic mapping proposal](rig-mapping.md) can suggest a reviewed list before this explicit transfer step.

This is **local rest-relative transfer**, with optional reviewed anatomical axis and length calibration. Mapping two node indices does not
establish anatomical correctness or compatible joint axes. It does not reproduce
an equivalent world-space trajectory across arbitrary skeletons. Inspect the
source and target node hierarchy, rest transforms and clip names first; choose the
mapping and translation policy deliberately, then inspect playback.

## Reviewed anatomical frames

Optional `calibration` entries resolve different local bone axes and proportions.
Each mapped `source_node` supplies a `source` and `target` frame:

```json
{"source_node":1,
 "source":{"mode":"child","node":2,"pole":[1,0,0]},
 "target":{"mode":"child","node":9,"pole":[0,0,1]},
 "scale_translation":true}
```

A child must be a direct rest child of the mapped joint; its local offset gives
+Y and bone length. The projected pole gives +X and resolves roll. For terminal
joints use `{"mode":"explicit","axis":[0,1,0],"pole":[1,0,0],"length":1}`.
Parallel/zero poles, duplicate calibrations and conflicting mapped tips fail.
There are at most 128 calibrations. Local lengths are 0.00001–100000 and the
optional target/source translation ratio is 0.001–1000. These are local rest
lengths, not world-space height estimates or joint-limit inference.

With source/target bases S/T, `C=T*inverse(S)`. Rotation transfers as
`target_rest*C*(inverse(source_rest)*sample)*inverse(C)`. Scaled translation
uses `P=target_rest*C*inverse(source_rest)` to rotate the source offset, then
multiplies by the explicit policy scale and optional local length ratio. `rest`
holds translation regardless of calibration. Scale tracks retain their existing
rest-relative ratio. Uncalibrated nodes retain legacy arithmetic.

The result reports resolved bases, maps, lengths and ratios under
`retarget.calibration`, with algorithm `engine.anatomical-frame-retarget@1`.
Review these measurements and playback before publication. This aligns reviewed
frames; it does not infer anatomy, contact constraints, gait or equivalent
world trajectories.

## Read, prepare, persist

Import both original GLB files through the public asset operation. Run the
character `inspect` operation on each returned content ID. Names are labels;
`source_node` and `target_node` below are the immutable glTF node indices from
those reports, not skin-palette slots, runtime ECS indices or UUIDs.

```json
{
  "operation": "retarget",
  "source_asset_id": "SOURCE_64_HEX_CONTENT_ID",
  "target_asset_id": "TARGET_64_HEX_CONTENT_ID",
  "root_id": "50000000-0000-4000-8000-000000000021",
  "mapping": [
    {"source_node": 1, "target_node": 1},
    {"source_node": 2, "target_node": 2},
    {"source_node": 3, "target_node": 3}
  ],
  "translation": {"mode": "rest"},
  "clips": {
    "idle": {"source": null, "looped": true},
    "reach": {"source": "reach", "looped": true}
  },
  "autoplay": "reach"
}
```

The global `translation` policy is required. `rest` preserves target bone offsets
and root translation. To copy source translation offsets, explicitly choose
`{"mode":"scaled_delta","scale":1.25}`. Scale is finite in `[0,1000]`; zero
holds target rest exactly. A mapping entry may override `translation` for that
node. An omitted or null override inherits the global policy. There is no
height-based scale estimation; optional reviewed calibration provides parent-axis alignment.

Each clip alias requires a `source` field: an exact inspected clip name, or an
explicit null to author a 60-tick target-rest clip. An omitted `source` is an
error. Select at least one alias; an empty selection does not implicitly import
all clips. `looped` defaults to false. Optional `parent`, root `transform` and
`autoplay` have the same meaning as ordinary character preparation. Autoplay must
name a returned alias; leave it null when an animation machine or blend graph
will own playback.

Use the same request on all transports:

```sh
engine character --project ROOT --request retarget.json
```

HTTP: `POST /api/character`. MCP: `engine_character` with `{"request": ...}`.
`engine schema` from the project directory and MCP `tools/list` expose the same
request schema; capabilities include `character.retarget`.

Retargeting observes a **fresh selected publication**. A stale or absent build
returns `build_not_fresh`; build explicitly before retrying. Unlike legacy
inspect/prepare dispatch, this operation does not compile or select a profile.
Pending project transaction recovery returns `pending_recovery` without
publishing that decision. The cooperative project lock protects asset reads and
is released when preparation ends; it is not held across the eventual apply.

The result includes:

- `entities` and `node_entities`, compatible with ordinary character preparation.
  Node UUIDs derive from the supplied root UUID and target node index. Every
  target node retains its local rest transform, parent and name. Mesh selectors,
  skin indices and ordered joint UUID palettes reference the original target
  asset; inverse binds remain in that immutable asset.
- `retarget.mapping` with resolved per-node policies, selected clip names,
  duration, loop flags, baked sample count, unmapped target indices, and bounded
  diagnostics for omitted source channels or held source translations.
- Exact source/target content IDs and `provenance.algorithm`.
  `provenance.transfer_request_sha256` hashes only the normalized internal
  `{mapping,translation,clips}` transfer request plus `calibration` when nonempty. It is **not** a fragment hash;
  it excludes asset IDs, root UUID, parent, root transform and autoplay. Preserve
  those explicit result fields and the request alongside it for reproducibility.
- The selected `validation_catalog`. This is preparation evidence, not a
  destination scene revision or authorization to overwrite existing entities.

Inspect the destination scene, review UUID collisions, and merge the returned
fragment through `engine_apply` or `engine_transact` with that observation's
original document revision and validation catalog. A confirmed conflict requires
reconsidering the merge. Retry an uncertain commit using its original request ID
and payload. Retarget preparation has no transaction receipt because it writes
no authored source. Retain the preparation report/provenance yourself if needed;
no hidden runtime component or automatic provenance file is created. The exported
rig contains baked tracks; it does not fetch the source animation at runtime.
Carry required source-animation and target-model attribution in project credits.

## Transform math

For an uncalibrated mapped source node, let `S` be its local rest transform, `A(t)` its baked
source transform at integer tick `t`, and `T` the target node's local rest.

| Channel | Transferred target value |
| --- | --- |
| Rotation | Normalize `T.rotation * inverse(S.rotation) * A(t).rotation`, using a normalized local quaternion delta. |
| Translation, `rest` | `T.translation`; omit the source translation track. |
| Translation, `scaled_delta(k)` | `T.translation + k * (A(t).translation - S.translation)`. |
| Scale | Componentwise `T.scale * (A(t).scale / S.scale)`. |

Without calibration the rotation delta is not conjugated through a bone basis.
Translation deltas remain in source-parent axes; policy scale alone does not
align parent axes. The reviewed calibration above supplies that map. Different rest
orientations, bone lengths and omitted intermediate nodes can therefore change
world motion, contact and reach. Nearest mapped ancestors must correspond, but
this structural check cannot infer anatomy or compensate for omitted animated
ancestors.

Neutral channels preserve target rest values exactly where possible. The general
computed rotation branch uses one normalized quaternion representative, with the
first nonzero `(w,x,y,z)` component positive. Fast paths instead preserve the
exact target-rest bits for neutral rotations or source-sample bits when the
source and target rest rotations are identical; those admitted values may retain
either sign and their original normalization tolerance. `q` and `-q` describe the
same transferred rotation. Missing source channels leave the target channel at
rest. Unmapped source channels are
omitted with a diagnostic; unmapped target nodes keep rest. No source markers are
invented, and transfer does not change the target skin weights or inverse binds.

The importer has already baked source LINEAR/STEP/CUBICSPLINE channels at 60 Hz.
Retargeting transforms those exact samples and preserves duration and endpoint;
it does not evaluate source interpolation again. Only exactly constant output
tracks are compacted to endpoint keys during RigClip preparation. Returned
`engine.rig@1` clips work with ordinary playback, state machines, blend graphs and
optional translation root motion, subject to their existing ownership rules.

## Bounds and diagnostics

Each skeleton and mapping has at most 128 nodes, with at most 64 hierarchy levels.
Mappings are one-to-one and reject absent indices, duplicate source/target nodes
and conflicting nearest mapped ancestry. Select at most 32 clip aliases. The
complete dense retarget result is capped at 131,072 samples **before allocation**,
including explicit rest clips, even when constant-track compaction would later
reduce the key count. Source duration remains bounded to 36,000 ticks.

Final runtime admission still enforces 4,096 keys per track, 131,072 total rig
keys, and an 8 MiB returned fragment bound. The eventual complete merged scene
has its own 8 MiB limit. All source/target rest transforms and transferred output
must satisfy translation ±100,000, positive scale `[0.001,1000]` and normalized
finite quaternions. Unsafe ratio/scaled-delta amplification is rejected, not
clamped. Source and target project assets remain subject to the 32 MiB import
limit; only lightweight source nodes/clips are retained while decoding the target.

Errors use `character_retarget_failed` plus diagnostic codes and JSON pointers
(such as `retarget_duplicate_mapping`, `retarget_mapping_hierarchy`,
`retarget_transform_bounds` or `retarget_sample_budget`). Ordinary asset import,
path or catalog errors keep their existing codes. At most 256 nonfatal channel
diagnostics are returned; `diagnostics_omitted` reports further omitted entries.
Diagnostic paths into clips/animations use the named source or selected alias as
indicated; the source asset remains immutable.

## Verification and limits

```sh
cargo test -p engine_assets --test it --locked -- retarget::
cargo test -p engine_cli --test it --locked -- retargeting:: characters::
node crates/engine_assets/examples/verify_retarget.mjs
```

Tests cover nonidentity rest rotations, unequal offsets, scale/translation
policies, antipodal quaternions, rejected mappings/bounds, both real imported
assets, read-only admission, exact transport results and checkpoint continuation.
The conformance example compares the entire native/Wasm preparation result for
held, scaled and zero-override policies without dropped fields or rounding; its
report is `target/retarget-conformance.json`. These checks establish the explicit
math/operation contract, not motion quality across arbitrary skeletons.

The separate mapping operation can propose correspondences, and reviewed
calibration aligns bone axes. Neither supplies anatomical constraints, contact
preservation, root trajectory alignment or morph retargeting. Planar runtime
motion warping is a separate explicit system. IK is a separate explicit post-animation pose
modifier; it does not make an unspecified skeleton mapping correct.
