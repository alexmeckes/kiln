# Skeletal 2D sprites

`engine.sprite_skin2d@1` gives a Sprite a bounded weighted triangle mesh. The
existing `Rig`/`Joint` animation system supplies bone transforms: named clips,
legacy crossfades, blend graphs, controllers, pause/seek and checkpoint replay
remain the same APIs described in [animation blending](animation-blending.md).
There is no second animation implementation in JavaScript.

## Bind authored geometry

Import the atlas normally, set up `engine.sprite@1`, and author a planar bone
hierarchy using Transform entities or named rig joints. Use Z-axis rotations;
composed XY shear/nonuniform scale is supported, out-of-plane rotations are not.
Inspect the scene, then call `engine sprites --project ROOT --request REQUEST`:

```json
{
  "action":"prepare_skin",
  "scene":"scenes/main.scene.json",
  "entity":"76000000-0000-4000-8000-000000000001",
  "bones":[
    "76000000-0000-4000-8000-000000000003",
    "76000000-0000-4000-8000-000000000004"
  ],
  "vertices":[
    {"position":[0,0],"uv":[0,1],"joints":[0,1,0,0],"weights":[1,0,0,0]},
    {"position":[1,0],"uv":[1,1],"joints":[0,1,0,0],"weights":[0.5,0.5,0,0]},
    {"position":[0,1],"uv":[0,0],"joints":[0,1,0,0],"weights":[0,1,0,0]}
  ],
  "triangles":[[0,1,2]],
  "document_revision":"ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog":"ORIGINAL_VALIDATION_CATALOG"
}
```

Bone list order defines palette indices. `joints` contains four indices, **not
UUIDs**; `weights` are nonnegative and sum to one. Admission allows 1e-4 floating
point sum error and sampling divides by the actual sum. Zero-weight slots still
need valid indices. Positions are sprite-local XY meters. UVs are normalized
within the Sprite's current atlas rectangle, measured from top-left. They are
independent of vertex position; arbitrary UV triangle mappings are supported.

Preparation reads the observed authored transforms and computes each inverse
bind as `inverse(bone_world_xy) * sprite_world_xy`. It does not execute game
startup, sample live animation, write a scene or infer a skeleton. It returns the
complete candidate component and exact operations. Publish with ordinary guarded
`engine apply`, preserving its original document revision and validation catalog.
An edit to any bone invalidates that scene observation. Existing binds remain
fixed until you explicitly prepare and publish a rebind. CLI, MCP and HTTP share
this operation. `inspect` includes the authored skin.

You can author the component directly with `bones:[{entity,inverse_bind}]`,
`vertices` and `triangles`; each inverse bind is a column-major affine 3×3 matrix.
Preparation is the safer route for newly authored bones. This is an explicit
engine mesh format, not a Spine/DragonBones importer or interactive weight-painting tool.
The separate bounded image-driven preparation below can propose a chain and weights.

## Image-driven chain preparation

`engine sprites --project ROOT --request REQUEST.json` accepts:

```json
{"action":"auto_rig","scene":"scene.json","request":{
  "entity":"SPRITE_UUID","document_revision":"ORIGINAL_REVISION",
  "validation_catalog":"ORIGINAL_CATALOG",
  "options":{"cells":[16,16],"joints":4,"alpha_threshold":16}
}}
```

This reads the immutable PNG/JPEG referenced by a static Sprite. Its UV frame must
resolve to exact image pixels, with at most 1,048,576 cropped pixels. Existing
rigs, skins or named frame playback are rejected rather than silently rebound.
Opaque pixels select occupied grid cells; one four-connected occupied island is
required. The principal image direction forms centroid bands for a bone chain.
Near-isotropic silhouettes require explicit `axis:[x,y]` in sprite-local metres;
empty bands require fewer joints or a different axis. This is a single-chain
heuristic, not automatic biped/limb recognition or exact contour tracing.

Cells range 2–21 on each axis, bones 2–32, threshold 1–255. At most 484 shared
vertices and 882 triangles cover occupied cells; coarse boundary cells can
include transparent pixels. Weights use the nearest two bone segments. Sprite
size, anchor and UV flips participate in silhouette placement; texture ownership
and rendering flips remain on Sprite. Inverse binds come from the complete
proposed authored hierarchy, with deterministic owner/index-derived bone UUIDs.

The read-only result includes measurements, `preparation_hash`, generated
entities, `review_required:true` and complete `operations` to create bones plus
Rig/SpriteSkin2d. The rig has a held `rest` clip and no autoplay. Inspect and add
motion deliberately. Apply the complete operations with the returned original
scene/catalog guards; reuse the identical request ID and payload for an uncertain
retry. No texture, authored scene or existing binding is changed by preparation.

Asset algorithm tests cover ambiguity, crop bounds, disconnected islands, flips
and normalized weights. CLI sprite tests exercise original guards, publication,
retry and save continuation. `scripts/check-animation-expansion.mjs` compares
complete native/Wasm generated meshes, weights and anatomical transfer results.

## Ownership and rendering

Sprite texture, atlas rectangle, flips, tint, filter and painter layer retain
their ordinary contracts. Named atlas animation can change its UV frame. Explicit
meter geometry replaces Sprite `size`/`anchor`, including sampled size/pivot
changes; edit the mesh or its entity transform to resize/reposition geometry.
Flips affect UVs only. Sprite-owned texture assets remain ordinary declared
import/export dependencies, and a skin needs no generated mesh asset.

Bone and owner frames must be bounded, invertible planar XY transforms. Bone Z
translations do not deform geometry; the Sprite's Z and layer set painter depth.
A mesh can bind ordinary Transform entities as well as joints. It cannot share
its entity with a 3D mesh/skin, shape or tilemap. Animation writes bone transforms;
skinning, renderer framing and picking read them. Colliders do not deform.

At each presentation sample the engine retains source geometry and sampled bone
matrices. The renderer evaluates the same bounded linear skinning helper used by
admission. Shared native/browser interpolation first interpolates local bone poses and composes
hierarchies, then resamples the palette; it does not blend already-deformed
vertices. Topology, bind or weight changes snap interpolation. Saves store the
ordinary authored mesh and bone-animation state; render palettes are derived.

Each deformed triangle uses the common sprite pipeline, atlas clamp, material
program and painter ordering. Bounds encompass the deformed vertices. Frustum
culling is conservative and geometric picking uses the actual triangle, ignoring
texture alpha as with ordinary sprites. Runtime-collapsed triangles are skipped;
degenerate authored source triangles are rejected. Full source budgets and hidden
skin validity are checked before GPU admission, independently of visibility.

## Limits

- 1..32 distinct bone UUIDs, 3..512 vertices and 1..1024 triangles per skin.
- Four influences per vertex; positions within ±10,000 local meters, UVs in 0..1.
- 128 skins and 32,768 weighted vertices per scene.
- The existing 65,536 2D primitive budget counts every skin triangle together with
  ordinary sprites and tile cells, including hidden source geometry.
- Deformed local vertices and affine matrix entries stay within ±100,000.
  Singular or out-of-plane live poses fail validation; they are not flattened
  silently. The existing 8 MiB authored scene limit still applies.

## Verification

```sh
cargo test -p engine_features --test it --locked -- skeletal2d::
cargo test -p engine_render --lib --locked
cargo test -p engine_web --lib --locked
cargo test -p engine_cli --test it --locked -- sprites::
node scripts/check-skeletal2d.mjs test-results/NEW-SKELETAL-PROOF
node scripts/check-skeletal2d-browser.mjs --output test-results/NEW-SKELETAL-BROWSER --fixture test-results/NEW-SKELETAL-PROOF/engine_features-skeletal2d/native.json
```

Use matching fresh native CLI and `scripts/build-web.sh` output before browser
acceptance. The SDK-only conformance fixture compares complete native/release-Wasm
snapshots, vertex deformation and saved continuation for rigs and graphs,
including pause and crossfade. Browser acceptance checks WebGPU and WebGL2 pixels,
deformed picking/bounds, immutable rendering and saved continuation. CLI tests
cover source-only preparation, stale guards, idempotent publication and exported
texture dependency preservation. The fixture is an animated strip, not a game.

For a real generated-rig browser check, run
`cargo run -p engine_cli --example sprite_rig_fixture --locked -- test-results/NEW_RIG_PROOF`
with that output directory absent. This diagnostic uses public asset/preparation/apply
operations, adds a bend clip and records a full native snapshot at tick 45.
After the matching web build, `python3 scripts/serve-render-capabilities.py --port 4197 --sprite-rig-dir test-results/NEW_RIG_PROOF`
serves `/sprite-rig.html?backend=webgpu` and `?backend=webgl`. Run the button;
the report checks changed pixels, deformed bounds, geometric picking, unchanged
state during drawing, saved continuation and exact full native/browser snapshots.
Stop the fixture server afterward. It creates no game crate or separate target.
