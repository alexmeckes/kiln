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

Two optional fields, `strength` and `crease`, fold the frozen toon schema's
`outline.silhouette` and `outline.crease` into the same object (see
[Strength, crease and pixel parameters](#strength-crease-and-pixel-parameters)):
`{ "width": 1, "strength": 0.42, "crease": 1 }`.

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
| `strength` | Optional number 0–1 (or `null`), default absent. When present the silhouette multiplies the scene's linear colour by `strength` (0 black, 1 unchanged) and `color` is ignored. |
| `crease` | Number 0–1, default 0: the linear level added on interior crease lines. |

Unknown fields are rejected. Authored RGB, `strength` and `crease` bounds are checked
before conversion to `f32`, so values just outside 0–1 cannot become valid through
rounding. Absent `strength` and zero `crease` leave the serialized shape unchanged. Width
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
8,320-byte style uniform (8,192 for the owners, 128 of per-view parameters) and an
additional four bytes per internal pixel for the owner target (four more with crease
lines); depth uses the existing packed-depth path. Existing adapter and
render-target byte budgets still apply. With no enabled source, the default
rendering path allocates no outline target/style buffer and runs no outline
pass. The shared outline shader and its `Rgba8Unorm` (and, where supported,
`Rgba16Float`) pipelines are compiled during renderer creation,
including when no scene requests outlines. The outline pipelines follow the
scene accumulation format, not the HDR flag: the `Rgba8UnormSrgb` variants are
compiled with the other sRGB scene pipelines on first use of that scene or in
`prewarm()`, so renderers that never use it create nothing new (that set is now
17 pipelines: 14 scene pipelines and the three outline draws, counted in
`pipeline_prepares`).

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
follows the existing [build identity](../architecture/build-identities.md) and checkpoint
compatibility rules; this feature does not introduce checkpoint migration.

## Strength, crease and pixel parameters

These implement the outline remainder of the frozen
[pixel presentation design](../architecture/pixel-presentation.md#one-pixel-outlines) on this pass. All
of it is opt-in: a scene whose materials omit `strength` and `crease` and whose
`render_pipeline.pixel` omits `outlines` (or leaves `enabled` false) draws the
silhouettes above byte for byte and allocates nothing more.

**Strength.** With `strength` the owner's silhouette pixels are drawn with a
`DstColor x Src` blend: the scene colour already in the pixel, in linear light, times
`strength`. The same Chebyshev selection, width, owner ids, `outline_ids` and ordering
apply; only the blend differs, so a strength owner and a flat owner can share a frame
(the flat dilation and the strength dilation are separate draws of one pass, and each
is skipped when no owner needs it). The pipeline exists for every accumulation format
(`Rgba8Unorm`, `Rgba16Float`, `Rgba8UnormSrgb`). In the palette-exact configuration
the sRGB attachment blends in linear light and encodes, so an edge pixel is
`encode(decode(dst) * strength)`: exact for strength 0 and 1, and within one output
code of the real-valued product otherwise (the sRGB8 encode rounds differently on
some GPUs at ties). The silhouette is the outward dilation of the nearer object onto
the pixels beside it, so "darken what is behind the edge" is `strength` below 1.

**Crease.** An owner with `crease > 0` marks pixels on convex interior edges and adds
`crease` of linear light there (additive blend, so 1 saturates to white). The pass
needs `render_pipeline.pixel.outlines.enabled`; without it `crease` is dormant. A
pixel `p` is marked when a neighbour `q` in the kernel has the same exact identity
(owner and, with `outline_ids: instance`, instance), the view depths differ by at
most `depth_threshold + depth_slope * depth(p)`, `1 - dot(n_p, n_q) >
normal_threshold`, and `q` lies behind `p`'s tangent plane (`dot(q - p, n_p) < 0`, a
convex edge). Concave folds are skipped, and depth steps are left to the silhouette.
Both pixels either side of a convex edge are marked. Normals are the facing world
normal of each fragment, stored octahedrally; dot products do not depend on the
space. Only the interpolated vertex normal is used (normal maps do not move creases),
so flat-shaded faces crease and smooth surfaces do not.

**Pixel parameters.** With `pixel.outlines.enabled` the silhouette test changes from
the one-24-bit-unit depth tolerance to metres of view depth: a source pixel paints a
destination when it is nearer by more than `depth_threshold + depth_slope *
source depth`, so surfaces closer than the threshold (a coin on a table) draw no
edge. `kernel` is `cross` (the neighbours within Manhattan distance `width`, the four
at width 1) or `square` (the Chebyshev square used without pixel mode). `kernel` and
`depth_*` also bound the crease neighbours (`cross` four, `square` eight);
`normal_threshold` applies to the crease only. These are live uniforms: editing
thresholds or the kernel allocates nothing. `enabled` and any `crease > 0` decide
whether the normal target exists, so they are part of the allocation key.

**Prepass.** The opaque prepass writes the packed depth and the exact identity as
before; with crease lines it adds a third `Rgba8Unorm` target holding the
octahedral normal in RG (B and A unused), by multiple render targets (three colour
attachments; WebGL2 guarantees four). Capabilities report `outline_prepass: "mrt"`
and `pixel.outlines` reports `{ enabled, prepass, kernel, crease }`:
`prepass` is `"mrt"` while an outlined owner exists (else null) and `crease` is true
while the normal target is allocated. No adapter this renderer supports lacks three
colour attachments (WebGL2 guarantees four), so the design's two-pass fallback is not built.

Extra target bytes per internal pixel are 4 (identity) without crease lines and 8
with them; each view's style uniform is `STYLE_BYTES` (8,192 for the owner table plus
128 for the per-view parameters: inverse view-projection, viewport, view-depth row,
thresholds and kernel). The shared shader compiles three draws per accumulation
format (flat, strength, crease) and the prepass has a second fragment entry
(`_engine_fragment_outline_normal_depth`, `outline_prepass.wgsl`).

`capture_outline_prepass` (native, `#[doc(hidden)]`) reads the prepass back with a CPU
reference of both edge tests (`OutlinePrepass::sources`, `OutlinePrepass::crease`) that
the native cases compare against pixel for pixel.

This option does not implement a dedicated outline-animation system, sprite or
particle outlines, or the rest of the frozen pixel design.

## Verification

Build the matching native CLI and browser Wasm before public/browser checks.
The checks reuse the existing procedural geometry fixture and shared build
caches; they do not create a game or a private compiler cache.

```sh
cargo test -p engine_model --test it --locked -j2 -- outlines::
cargo test -p engine_core --test materials_lights --locked -j2
cargo test -p engine_render --features native --test outlines --locked -j2 -- --nocapture
python3 scripts/check-pixel-presentation.py --output test-results/NEW-PIXEL --case outline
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
