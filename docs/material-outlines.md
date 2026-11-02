# Bounded material silhouettes

`engine.material@1.outline` adds an optional silhouette style to the shared 3D
material path. Omit it, or set it to `null`, to disable outlines. An empty object
selects a black, one-pixel style:

```json
{
  "color": [1, 1, 1],
  "roughness": 0.5,
  "metallic": 0,
  "outline": { "color": [0, 0, 0], "width": 1 }
}
```

These are ordinary guarded material edits. Discover the exact contract through
`engine schema` or `engine discover`, then publish through the existing scene
operations. No new asset reference or material-program language is involved.
For imported meshes, this uses the existing `engine.material@1` override
semantics: the authored material also replaces imported material factors. There
is no independent GLB-part outline component; an imported surface without an
authored material override does not become an outline source.

## Style and pixel coordinates

| Field | Contract |
| --- | --- |
| `color` | Three finite **linear RGB** channels in 0–1, default black. |
| `width` | Integer 1–4, default 1, measured in each view's internal render pixels. |

Unknown fields are rejected. Authored RGB bounds are checked before conversion
to `f32`, so values just outside 0–1 cannot become valid through rounding. Width
zero is invalid; use `null` or omit the style to turn it off. A blended material
may retain a valid style, but does not become an outline source.

Width is independent of surface enlargement. For example, a one-pixel silhouette
in a 320×180 world image enlarged by four occupies four surface pixels. A named
secondary view uses its own internal pixels. The existing
[resolution and viewport mapping](render-resolution.md) contract still controls
stretching, bars, filtering and input coordinates.

## Rendering and occlusion

The source pass records packed 24-bit depth and an exact 32-bit owner ID for
visible opaque and alpha-masked meshes, procedural meshes, terrain, primitives,
immutable instance tables and bursts. Mask-discarded pixels do
not become sources, so cutout holes form boundaries. Blended geometry,
billboards and 2D sprites do not produce outlines.

For each destination pixel, the renderer searches a square Chebyshev
neighborhood out to the authored width, at most 81 taps for width four. It grows
source silhouettes outward, excludes the destination's own owner, and rejects
sources behind the destination depth. Overlapping candidates choose frontmost
depth, then nearest distance, then owner ID. This is a bounded image-space
silhouette operation; it does not identify geometric creases or alter mesh
normals.

Outline RGB is linear and receives no surface lighting or additional fog. Source
surfaces retain their existing fog. The outline pass runs
after opaque geometry and before blended geometry and XY sprites. Those later
layers can cover it. Outlines then pass through the existing scene
post-processing, exposure, tone mapping and output encoding. A chosen RGB is
therefore not a promise of an identical displayed palette color. Anti-aliasing,
filtering and bloom can also change the visible edge.

Ordinary entities have their own owner IDs. Immutable instance tables honor
`outline_ids`: `none`, `entity` or `instance`; the choice determines whether
instances merge into one silhouette owner or retain individual boundaries.
Burst particles have individual owners. IDs are assigned deterministically by
sorted UUID ownership: the upper 16 bits identify the style owner and the lower
16 bits distinguish instances when requested. These are derived presentation
data, not gameplay IDs.

Picking remains the existing geometric mesh/deformed-triangle query. Outline
pixels do not expand bounds or collision and do not create a hit on their own.
Pointer rays, editor tools and world-coordinate mapping keep their normal
contracts.

## Admission, allocations and saves

An admitted scene supports at most 512 active eligible outlined entity/style
owners, including offscreen owners. Admission counts independently of camera
visibility. Inactive entities, blended materials, nonmesh dormant styles and
instance tables with `outline_ids: "none"` do not consume this capacity. Each view uses an
8,192-byte style uniform and an additional four bytes per internal pixel for the
owner target; depth uses the existing packed-depth path. Existing adapter and
render-target byte budgets still apply. With no enabled source, the default
rendering path allocates no outline target/style buffer and runs no outline
pass. The shared outline shader and its `Rgba8Unorm` (and, where supported,
`Rgba16Float`) dilation pipelines are compiled during renderer creation,
including when no scene requests outlines. The dilation pipeline follows the
scene accumulation format, not the HDR flag: the `Rgba8UnormSrgb` variant is
compiled with the other sRGB scene pipelines on first use of that scene or in
`prewarm()`, so renderers that never use it create nothing new (that set is now
14 pipelines: 13 scene pipelines and this one, counted in `pipeline_prepares`).

## Palette-exact pixel scenes

In the palette-exact configuration (`render_pipeline.pixel` present, `hdr: off`,
`post.tone_mapping: none`) the scene accumulates in `Rgba8UnormSrgb`. The outline
shader writes the style colour as linear light and the sRGB attachment encodes
it, so an outline whose `color` is the linear value of a palette byte triple
produces exactly that triple on Metal, WebGPU and WebGL2, and `hdr: auto`
(float accumulation) gives the same bytes. The native and browser checks assert
this with palette48 `#f12bea`.

Owner IDs require separate batch keys where geometry previously shared a draw.
Color or width changes update style data without reuploading immutable instance
transforms. GPU targets, owner assignments, style buffers and pass receipts are
reconstructed from the retained authored scene after resize or device recovery.
They never feed simulation state.

The optional material style is authored data and participates in snapshots and
checkpoints, including dormant styles on blended materials. Omitted defaults
retain the prior serialized material shape. A changed component catalog still
follows the existing [build identity](build-identities.md) and checkpoint
compatibility rules; this feature does not introduce checkpoint migration.

This option implements bounded silhouettes only. It does not implement crease
outlines, a dedicated outline-animation system, the frozen `render_pipeline.pixel` block,
or the separate frozen toon schema in the broader
[pixel presentation design](pixel-presentation.md).

## Verification

Build the matching native CLI and browser Wasm before public/browser checks.
The checks reuse the existing procedural geometry fixture and shared build
caches; they do not create a game or a private compiler cache.

```sh
cargo test -p engine_model --test outlines --locked -j2
cargo test -p engine_core --test materials_lights --locked -j2
cargo test -p engine_render --features native --test outlines --locked -j2 -- --nocapture
node scripts/check-outlines-browser.mjs --output test-results/NEW-OUTLINES --reference test-results/outline-baseline/report.json
node crates/engine_core/examples/verify_procedural_geometry.mjs
```

Capture a pre-feature browser baseline with `--baseline --output
test-results/outline-baseline` before comparing default output. Each report binds
its fixture and build; use the same backend and machine. Set
`ENGINE_OUTLINE_EVIDENCE` to an absolute fresh directory to retain native output.

Model checks cover raw numeric bounds, width and unknown fields, defaults and
dormant styles. Core checks cover material projection and checkpoint
restoration. GPU checks separately establish silhouette width, ownership,
occlusion, cutouts, transparency ordering, resolution/secondary-view behavior
and restoration on the affected native and browser backends. Exact native/Wasm
checkpoint comparison establishes authored/state parity, not matching pixels
across GPU implementations. The palette-exact case (`palette_exact_pixel_scene_...`
in the native test and `palette-exact-hdr-*` in the browser check) fails on
`d8c04e5` with a pipeline/attachment format validation fault.


## Recorded acceptance (2026-10-28)

The native Metal fixture passed 27 cases; actual WebGPU and WebGL2 passed 31
cases each. A CPU Chebyshev-dilation oracle matches every pixel for widths one,
two and four, including cutout holes. Checks cover same-fill overlapping owners,
opaque/masked occlusion, dormant blended styles, instance identity policies,
style edits without static-buffer uploads, resize, secondary-view pixel grids,
unchanged geometric picking and complete saved-state/pixel restoration.

A foreground half-opacity blue surface over a magenta outline produced RGB
`(196,63,243)` under both sorted and weighted transparency on all three backends.
The maximum error from the expected linear-light blend was 0.445 output codes,
within the 1.6-code half-float/sRGB8 bound. Browser checks also reconstruct a new
renderer from the same scene and compare exact pixels; this is reconstruction
evidence, not a new device-loss/lifecycle certification.

At a 64×64 internal image on a 192×192 surface, tracked active resources increase
from 262,144 to 286,720 bytes: 16,384 for IDs and 8,192 for styles. Enabled outlines
add one depth/identity pass and one silhouette pass. With no source, dormant
blended styles or `outline_ids: "none"`, the additional active resources/passes
are absent. Rejecting a 513-owner candidate preserves prior allocations and the
previous frame. These are bounded correctness/accounting checks, not an FPS or
physical-mobile performance claim.

Pre-outline PBR/unlit/toon/snap captures remain exact on each browser backend.
The existing 31-case toon/snap suite also passes on both backends after the shared
shader change. Local evidence: `test-results/outlines-native-final/report.json`,
`test-results/outlines-browser-final/report.json`,
`test-results/outlines-toon-regression/report.json`, and complete native/Wasm
continuation in `test-results/outlines-20261028/`.
