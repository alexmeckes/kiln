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

This adds the bounded material ramp primitive, not the complete frozen
[pixel-presentation design](pixel-presentation.md). There is no row-index base
texture mode, glint, dithering, outline, GLB part-name ramp mapping or new GLB
extension import. Sprites and particle billboard paths retain their own shading.

Use [tone bypass](unlit-materials.md) with neutral exposure/adjustments when
checking swatches. Fog, bloom, alpha blending and output filtering can alter
colors. LDR accumulation still quantizes linear values; this is not a promise of
palette-exact final pixels or identical pixels across GPU implementations.

## Verification

The existing procedural and instance fixtures provide the checks; no game or
private compiler cache is needed. Build matching current CLI and browser Wasm
before running the browser helper.

```sh
cargo test -p engine_model --test toon --locked -j2
cargo test -p engine_assets toon_tests --locked -j2
cargo test -p engine_cli --test material dormant_toon --locked -j2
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
