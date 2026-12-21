# Palette and toon materials

Use `engine.material@1.shading: "toon"` for bounded lighting bands on the shared
3D mesh path. Existing PBR and unlit defaults are unchanged. Discover the
registered material contract before applying a guarded scene edit.

```json
{
  "color": [1, 1, 1],
  "roughness": 0.5,
  "metallic": 0,
  "shading": "toon",
  "toon": {
    "thresholds": [0, 0.4, 0.8],
    "bands": [[0.02, 0.04, 0.08], [0.15, 0.3, 0.5], [0.7, 0.85, 1]],
    "light_scale": 0.2546479,
    "ambient_scale": 1,
    "texture_mode": "none"
  }
}
```

Optional fields, each omitted at its default so documents that do not use them
serialize and hash exactly as before: `parts`, `texture_mode: "row_index"`, `glint`
and `dither` ([below](#glb-part-rows-row-index-glint-and-dither)).

## Ramp contract

Supply exactly one of `bands` or `palette`. Inline `bands` are **linear RGB**
triplets in [0,1]. `palette` is a declared SHA256 texture asset interpreted as an
sRGB atlas: width equals the threshold count, height is 1..256. Use a lossless PNG
for authored swatches. Atlas alpha is ignored. All declared palettes, including
those on dormant PBR/unlit materials, must exist and pass content admission.

`thresholds` contains 2..8 finite values in [0,64], starts at zero and strictly
increases, including after conversion to f32. Its length equals the inline band
count or atlas width. The selected band is the highest threshold less than or
equal to the sampled lighting intensity. CPU validation checks authored numbers
before narrowing and rejects unknown fields.

The scalar lighting intensity is `light_scale * direct + ambient_scale * ambient`.
Direct light uses linear luminance, Lambert N·L and received shadow visibility
for the directional light and the existing bounded local lights/attenuation.
Ambient uses the existing hemisphere factor `0.55 + 0.45 * max(normal.y, 0)`.
`light_scale` defaults to 0.8/π; `ambient_scale` defaults to 1. Both accept [0,16].
Image lighting, lightmaps, metallic/roughness specular and ambient occlusion do not
enter this equation. Normal maps still supply the shaded normal.

`texture_mode: "none"` uses the chosen ramp RGB directly. `"multiply"` multiplies
it by the existing linear base color, decoded base-color texture and terrain
color. Material opacity, masks, depth, transparency and geometric picking retain
their existing contracts. Emission, fog and post-processing still apply.

## GLB part rows, row index, glint and dither

These fields fold the remainder of the frozen `engine.toon_shading@1` design into
`engine.material@1.toon` ([register](../architecture/pixel-presentation.md#schema-register)); there is no
second toon component. They are inert unless authored.

- `parts`: at most 16 entries, GLB material name (1..64 bytes) to row 0..255. An
  entity with an authored material and a GLB mesh draws each primitive with the row of
  its glTF material name, else `row`. `engine_assets` keeps the name on
  `Material.name` (absent for unnamed materials and for names over 64 bytes, which
  cannot key a mapping). The final row is
  `min(part row (or row) + row_offset + instance palette_row, atlas_height - 1)`. A
  name with no mapping uses `row`; a mapped name no primitive has is ignored. Inline
  `bands` have one row, so `parts` has no effect there. The legacy static GLB path
  carries no names.
- `texture_mode: "row_index"` (palette atlas only): the base-color texture's **red byte**
  at mip zero (`textureLoad`, UV wrapped as repeat, the entity's UV0 transform applied)
  is the base row for that texel and replaces `row` and `parts`; `row_offset` and the
  instance row still add, and the sum clamps. Green, blue and alpha do not select rows
  (alpha still drives the alpha mode). The colour map of a toon-shaded material is bound
  through its undecoded view for this mode, so the byte is the row. Admission requires a
  toon-shaded entity to name a loaded `color_texture`. A dormant `row_index` on a PBR or
  unlit material changes nothing: its colour map keeps the decoded sRGB view. The texture should be a lossless 8-bit PNG: JPEG artefacts
  change the byte. Material-authored external textures always use the shared
  repeat/trilinear sampler, so "nearest, mip-free" is not an authorable property here;
  the integer fetch makes the sampler irrelevant.
- `glint`: `{threshold (0, 64], color, shininess 1..1024}`. The Blinn term
  `light_scale * lum(sun) * max(N.H, 0)^shininess * shadow` is compared with
  `threshold`; at or above it the glint `color` replaces the ramp colour entirely
  (it is not multiplied by the base color). `color` is **linear RGB** in [0,1], like
  inline `bands`. `H` is the half vector of the sun direction and the eye vector; local
  lights do not contribute.
- `dither`: 0..1, default 0. For each boundary `j` the threshold slides per pixel by
  `s * width`, where `s = (bayer - 0.5) * dither`, `bayer = (rank + 0.5) / 16` for the
  4x4 Bayer matrix at the pixel's `(x mod 4, y mod 4)`, and `width` is the band below
  (`threshold[j] - threshold[j-1]`) when `s <= 0` or the band above
  (`threshold[j+1] - threshold[j]`) when `s > 0`; the top boundary has no band above
  and uses the band below. A pixel takes the highest band whose slid threshold it
  reaches. A slid boundary stays within half a band of where it was, so it never passes
  a neighbouring boundary, a pixel lands at most one band from its undithered band on
  any ramp, and each band keeps its palette colours. On a ramp of equal widths the
  dithered zone around a boundary spans `dither` times the band width. This is the
  pattern and the **target-pixel coordinates** of
  the `engine.dither_fade@1` LOD fade: the render target includes the pixel block's
  `overscan`, so visible internal pixel `(x, y)` uses cell
  `((x + overscan) mod 4, (y + overscan) mod 4)`; the `pixel.overscan` receipt reports it.

The `toon_shading` capability receipt lists the new fields and `row_clamped`: the number
of toon-shaded draws in the last view (one per entity, GLB part, instance-set part or
burst part) whose authored row plus `row_offset` lay past the atlas (including `parts`).
Dormant toon settings on PBR or unlit materials are not counted. Rows that resolve on
the GPU, from an instance lane or a texel, clamp there and are not counted.

## Instance rows and lifetime

`row` and `row_offset` are integers in [0,255], default zero. Atlas row selection is
`min(row + row_offset + instance.palette_row, atlas_height - 1)`. Ordinary meshes
use instance row zero; EINS tables and analytic bursts supply their existing row.
Inline bands have one row. Sampling uses integer texels at mip zero, with no
palette interpolation. Per-instance rows do not split material batches, and
changing only material toon settings does not reupload immutable EINS tables.

The material configuration and instance rows are authored/checkpoint state.
Textures are immutable content-addressed assets. GPU bindings and row lookup are
reconstructed after load/device recovery; they never feed back into simulation.
Exact saves still require compatible catalogs, simulation and initial content.

## Color and scope

This is the bounded material ramp primitive plus the folded remainder of the frozen
[toon schema](../architecture/pixel-presentation.md): part rows, the row-index texture mode, glint and
band dither. Outline strength and crease live on `engine.material@1.outline`
([material outlines](material-outlines.md#strength-crease-and-pixel-parameters)); `#rrggbb` bands, a separate
`mode` (use `shading`) and new GLB extensions are not part of it. Sprites and particle billboard paths retain their own
shading.

Use [tone bypass](unlit-materials.md) with neutral exposure/adjustments when
checking swatches. Fog, bloom, alpha blending and output filtering can alter
colors. LDR accumulation still quantizes linear values; this is not a promise of
palette-exact final pixels or identical pixels across GPU implementations.

## Verification

The existing procedural and instance fixtures provide the checks; no game or
private compiler cache is needed. Build matching current CLI and browser Wasm
before running the browser helper.

```sh
cargo test -p engine_model --test it --locked -j2 -- toon::
cargo test -p engine_assets toon_tests --locked -j2
cargo test -p engine_cli --test it --locked -j2 -- material::dormant_toon
cargo test -p engine_render --features native --test toon --locked -j2 -- --nocapture
node scripts/check-toon-browser.mjs --output test-results/NEW-TOON
node crates/engine_core/examples/verify_procedural_geometry.mjs
```

The CPU continuation helper compares complete native/Wasm presentation,
checkpoints and restored moving-geometry continuation. Its asset-backed case
compares declarations only; native/browser GPU checks separately admit textures
and exercise pixels. GPU reports cover band boundaries, palette rows, sRGB
sampling, lighting, alpha, batching and restoration. Default-rendering regression
uses the previous unlit helper's pre-change baseline and same-backend comparison.
Browser checks own and close their browser/server in `finally`.


The pixel-presentation cases `toon/parts`, `toon/sphere_ramp`, `toon/row_index`,
`toon/glint` and `toon/dither` (`scripts/check-pixel-presentation.py`,
`scripts/check-pixel-presentation-browser.mjs`, fixtures in
`test-assets/pixel-art/toon/`) check the folded fields against independent references:
exact part rows and a colour-only row swap, a lit sphere whose pixel set is the ramp
colours, texel rows, glint on both sides of its threshold, and per-pixel Bayer dither.
The CPU reference unit tests are `renderer_toon.rs`'s tests.

## Recorded GPU acceptance (2026-10-28)

Native Metal passed 22 toon cases and the camera-snap fixture. WebGPU and WebGL2
passed 31 cases each: two pre-feature defaults, 22 toon cases and seven snap
cases. PBR/unlit captures exactly matched the pre-toon images on each backend.
The 1,300-instance table remained one batch and one upload across material row
changes; burst row changes also affected the captured colors. Swatch assertions
use a 1.6 output-code bound for half-float radiance and sRGB8 conversion.

Local reports are `test-results/toon-native-final/report.json`,
`test-results/toon-browser/report.json` and `test-results/toon-baseline/report.json`.
These fixtures establish the listed behavior on their recorded builds; they do
not establish physical-phone performance or arbitrary-game visual quality.
