# Unlit materials and selectable tone mapping

Use `engine.material@1.shading: "unlit"` to bypass the 3D lighting equation.
Use `engine.render_pipeline@1.post.tone_mapping: "none"` to bypass ACES.
These are independent options: the defaults remain `pbr` and `aces`, and omitted
defaults retain their previous serialized form and rendering behavior.

```json
{
  "engine.material@1": {
    "color": [0.21404114, 0.03310477, 0.60382734],
    "roughness": 0.5,
    "metallic": 0,
    "shading": "unlit"
  },
  "engine.render_pipeline@1": {
    "hdr": "required",
    "environment": { "exposure": 1, "fog_density": 0 },
    "post": { "tone_mapping": "none", "exposure": 1 }
  }
}
```

These are ordinary component values, not a separate material-program language.
Discover fields with `engine schema` or `engine discover`, then use guarded scene
operations. Required material `color`, `roughness` and `metallic` fields remain
required for a stable material shape even when unlit ignores the latter two.

## Lighting, alpha and color spaces

Material `color` values and material-program base-color output are **linear RGB
factors**. Base-color and emissive texture RGB is decoded from sRGB; texture alpha
is linear. For example, display sRGB `[0.5,0.2,0.8]` converts approximately to the
linear material color in the example. To convert an sRGB channel `s`, use
`s / 12.92` when `s <= 0.04045`, otherwise `((s + 0.055) / 1.055)^2.4`.
Do not feed display hex-channel fractions directly into a linear color field
expecting the same displayed value.

The unlit 3D result is the existing material-program base color multiplied by the
decoded base-color texture (and any existing terrain layer color), plus material
emission multiplied by the decoded emissive texture. Unlit ignores received
directional/local lighting and shadows, environment lighting/reflections,
lightmaps, metallic/roughness and ambient occlusion. Required texture and normal
derivative preparation remains portable across WebGPU/WebGL2, while the BRDF,
environment-lighting evaluation and local-light loops are skipped.

Opacity, mask cutoff, backface/double-sided policy, depth tests and sorting or
weighted transparency retain their existing behavior. Opaque/masked unlit meshes
can still **cast** shadows. Picking remains geometric even for invisible masked
or transparent pixels. Materials with different shading modes have distinct
binding keys, so batching cannot silently mix their equations.

The option applies to the shared 3D mesh/primitive shading path, including its
authored material overrides. Imported GLB materials retain PBR unless overridden;
this does not add automatic `KHR_materials_unlit` import. Sprites, trails and
billboards retain their own material/lighting contracts; explicit 2D lighting
receivers are controlled by the separate [2D lighting contract](lighting2d.md).

## Post-processing remains explicit

The order remains:

1. Surface lighting or unlit base, plus emission, then surface fog and transparency.
2. Linear scene accumulation and optional bloom extraction/composition.
3. Environment exposure multiplied by post exposure.
4. ACES, or its explicit bypass with `tone_mapping: "none"`.
5. Saturation, contrast, tint, output clipping/encoding, optional FXAA and composition.

Fog still affects unlit geometry. Bloom can still add halos, and exposure/color
adjustments still change brightness or color. Tone bypass does not disable those
settings or permit values above the display range. To check an authored color,
use neutral exposure/adjustments, fog and bloom off, and inspect a fully covered
opaque pixel away from edges. [Resolution filtering](render-resolution.md) and
transparency can blend neighboring colors too.

`hdr: "required"` retains linear RGBA16F accumulation or rejects an unsupported
adapter. `hdr: "auto"` may fall back to linear RGBA8; `hdr: "off"` selects that
LDR path explicitly. **Tone bypass does not change those formats.** Linear RGBA8
quantizes dark values before display encoding and clips bright values before
post exposure; it is not palette-exact. HDR also has finite precision and does
not imply bit-identical pixels across GPU implementations. The broader planned
[pixel/toon/palette pipeline](../architecture/pixel-presentation.md) remains separate.

Tone selection updates an existing post uniform without reallocating render
targets. Material shading and tone selection are checkpointed authored data;
GPU bindings are reconstructed after load or device recovery. This is not a
checkpoint migration across incompatible catalogs or simulation builds.

## Verification

Build current matching CLI and browser Wasm before browser checks. The native
GPU and real-browser fixtures reuse the existing procedural triangle, plus small
color/alpha counterfactuals; they do not build a new game or private cache.

```sh
cargo test -p engine_core --test materials_lights --locked -j2
cargo test -p engine_model --test it --locked -j2 -- render_pipeline::
cargo test -p engine_render --features native --test unlit --locked -j2 -- --nocapture
node scripts/check-unlit-browser.mjs --output test-results/NEW-UNLIT
node crates/engine_core/examples/verify_procedural_geometry.mjs
```

The conformance helper compares complete native/Wasm checkpoints, material and
pipeline presentation, and restored moving-geometry continuation for all four
PBR/unlit × ACES/none combinations. It uses the shared SDK cache. GPU evidence
separately checks neutral swatches against format-derived error bounds, lighting
invariance, fog/exposure/bloom, textured color, alpha/depth, picking and saved
restoration. Default rendering is compared against a pre-feature browser capture
from the same fixture and backend; that is a fixture regression, not an assertion
of identical pixels on every GPU.

For a default-rendering regression across an engine change, first run the browser
helper with `--baseline --output BASELINE` using the earlier Wasm, then pass
`--reference BASELINE/report.json` to the final check. Each report records artifact
and fixture hashes; run on the same machine/browser/backend. Set
`ENGINE_UNLIT_EVIDENCE` to an absolute fresh directory to retain native images and
its report. GPU checks require an available native GPU or pinned Playwright
Chromium with both WebGPU/WebGL2; the browser/server close in `finally`.

## Recorded acceptance (2026-10-28)

The Apple Metal check passed 41 cases; WebGPU and WebGL2 passed 40 each. Omitted
defaults matched the pre-feature browser captures exactly on both backends, and
explicit PBR/ACES matched omitted settings. Cases cover directional/ambient and
point-light invariance, environment/lightmap/occlusion bypass with PBR
counterfactuals, emission, texture sampling, fog/exposure/bloom, alpha/depth,
geometric picking and exact saved-state/pixel restoration.

The six neutral RGB swatches had maximum error 0.484 output code with required
HDR and 3.295 with LDR, within the fixture's format-derived bounds. This records
why ACES bypass alone is not a promise of exact LDR palette reproduction. These
are correctness captures, not frame-time or physical-mobile measurements.
Local reports are `test-results/unlit-native/report.json`,
`test-results/unlit-browser/report.json` and `test-results/unlit-baseline/report.json`;
complete native/Wasm continuation is retained under `test-results/unlit-20261028`.
