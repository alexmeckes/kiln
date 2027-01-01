# Renderer capabilities and detail selection

These APIs belong to the reusable engine. The renderer receives sampled
presentation values, owns GPU resources, and never steps a game or changes a
snapshot. WebGPU and WebGL2 use the same bounded material, shadow, morph and detail
contracts. `ArenaRenderer.capabilities_json()` reports the actual backend, feature
limits and last-frame observations; these counters are not checkpoint state.

## Local shadows

Set `engine.light@1.cast_shadows` to `true`. The existing sixteen-light limit still
applies. A separate square depth atlas admits **twelve faces**: a point light
uses six, a spot uses one. Thus two point lights, twelve spots, or any combination
whose face cost is at most twelve are supported. Scene validation and raw renderer
admission both reject overflow; lights are never silently dropped. Disabled or
inactive lights consume neither a light slot nor shadow faces.

The atlas is at most 2,048 × 2,048 pixels, divided into four columns and four rows.
Each face is at most 512 × 512; the last row is reserved. Adapter limits may reduce
both sizes. Point faces cover +X, −X, +Y, −Y, +Z and −Z in world space. Spot
orientation follows the composed local −Z direction; shadowed spots require
`outer_cone` in `[0.01, 1.55]` radians. The near plane is
`max(range * 0.001, 0.0001)` metres and the far plane is `range`.

Each face retains an immutable projection while encoding. Opaque and masked
surfaces cast; masks use the same selected/transformed color UV and cutoff as the
color pass. Per-tile `set_scissor_rect` isolation in the 12-face local shadow
atlas pass (`crates/engine_render/src/renderer_view_pass.rs`) prevents cross-tile
bleeding across adjacent atlas cells, and four comparison taps are clamped within
each atlas face. Each active local shadow atlas face also applies
conservative per-face perspective frustum culling via
`FrustumPlanes::new(face_projection)` (skipping off-frustum static batches while
leaving skinned, morphed, and vertex-deformed casters unculled) and reports
`local_shadow_culled_draws` and `local_shadow_culled_instances` in
`capabilities_json()["shadows"]`. Blended surfaces receive shadows but do not
cast. Skinning and morph sampling are shared between color and shadow draws.
Global environment `shadows: false` disables both directional and local shadows.

Optional per-light shadow bias tuning on `engine.light@1`
(`LightDefinition` in `crates/engine_model/src/material.rs`, both omitted on
serialization at their defaults so existing scenes remain bit-exact):

- `shadow_bias`: `f32` in `[0.0, 0.05]`, default `0.0003` — constant depth bias
  per local shadowed spot/point/area light.
- `shadow_normal_bias`: `f32` in `[0.0, 0.05]`, default `0.0012` — normal-offset
  slope bias scaling per local light in `arena.wgsl` and `toon.wgsl`.

Live native headless GPU tests (`cargo test -p engine_render --features native --lib --locked`)
verify 3D spot and point `cast_shadows: true` occluders, custom `shadow_bias` /
`shadow_normal_bias`, PCF softness, and `cast_shadows: false` pixel parity.

This is fixed-resolution PCF with slope-dependent depth bias. [Rectangular emitters](../reference/area-transparency.md) average four sample views for approximate soft shadows. It does not provide
contact shadows, cascaded local shadows, automatic resolution
allocation or temporal filtering. Cube-face edges can show seams. The cap bounds
shadow passes, not a guarantee that twelve heavily populated faces meet a target
frame time.

## Materials and texture coordinates

`engine.material@1` adds:

- `occlusion_texture`: optional PNG/JPEG content ID. Linear red is ambient
  occlusion; it attenuates ambient light only.
- `occlusion_strength`: `[0,1]`, default `1`; zero disables the map's effect.
- `clearcoat` & `clearcoat_roughness`: optional `f32` fields in
  `0.0..=1.0` (`0.0` default, omitted on serialization when `0.0`) packed into
  the two unused padding lanes `transforms[0].rotation_set.w` (`values[19]`) and
  `transforms[1].rotation_set.w` (`values[27]`) of `_engine_MaterialParameters`
  (zero extra uniform bytes, zero collision with outline/2D sprite lanes,
  separate material batch keys). When
  `clearcoat > 0.0`, `arena.wgsl` evaluates an energy-conserving dielectric
  clearcoat GGX lobe (`F0 = 0.04`) across directional, local, and analytic
  sky/IBL lighting (WebGPU + WebGL2 GLSL ES 300 portable), staying 100%
  bit-exact at `clearcoat == 0.0`.
- `sheen` & `sheen_roughness`: optional `f32` fields in `0.0..=1.0`
  (`0.0` default, omitted on serialization when `0.0`) packed into the two
  unused padding lanes `transforms[2].rotation_set.w` (`values[35]`) and
  `transforms[3].rotation_set.w` (`values[43]`) of `_engine_MaterialParameters`
  (zero extra uniform bytes, zero collision with clearcoat or outline/2D sprite
  lanes, separate material batch keys). When `sheen > 0.0`, `arena.wgsl`
  evaluates a WebGPU + WebGL2 portable Charlie/velvet grazing fabric sheen lobe
  across directional, local, and ambient/sky lighting while staying 100%
  bit-exact at `sheen == 0.0`.
- `rim`: optional `f32` in `0.0..=4.0` (`0.0` default, omitted on
  serialization when `0.0`) packed into the final unused padding lane
  `transforms[4].rotation_set.w` (`values[51]`) of `_engine_MaterialParameters`
  (zero extra uniform bytes, separate material batch keys). When `rim > 0.0`,
  `arena.wgsl` adds WebGPU + WebGL2 portable directional-wrapped Fresnel rim
  lighting (`(1 - max(dot(N, V), 0))^3`) while staying 100% bit-exact at
  `rim == 0.0`.
- `uv_scroll`: optional `[f32; 2]` UV scroll velocity in UV
  cycles/second (`-100.0..=100.0` per axis, default `[0.0, 0.0]`, omitted on
  serialization when `[0.0, 0.0]`). When non-zero, `engine_render`
  (`renderer_material.rs` / `renderer_view_pass.rs`) advances texture map UV
  offsets deterministically from the presentation clock `time_seconds` using
  `f64` modulo-`1.0` wrapping before uniform packing—requiring zero shader
  changes and remaining 100% bit-exact when `[0.0, 0.0]` (ideal for animated
  water, lava, energy shields, and scrolling holograms on both WebGPU and
  WebGL2).
- `texture_transforms`: optional named transforms for `color`, `normal`,
  `metallic_roughness`, `emissive`, and `occlusion`.

Each transform has `offset: [0,0]`, `scale: [1,1]`, `rotation: 0` radians, and
`tex_coord: 0` by default. The operation is
`offset + rotation * (selected_uv * scale)`. Every numeric transform field is
finite and bounded to ±10,000; `tex_coord` is `0` or `1`. Individual image roles
keep their own sampler and transform. Negative or zero scale is allowed; a
collapsed normal-map parameterization falls back to the geometric normal.

Imported primitives must provide every UV set selected by a mapped material.
Generated boxes and spheres provide UV0 only; asking a mapped generated primitive
to use UV1 fails explicitly. UV1 alone does not imply a lightmap. Shared GLB
loading preserves `TEXCOORD_1`, occlusion strength and `KHR_texture_transform` for
all five channels, while other unsupported material extensions remain errors.
The CPU and GPU use UV0 tangents only for an untransformed UV0 normal map; other
normal map coordinates reconstruct the tangent frame from position/UV derivatives.

Color/emissive maps remain sRGB; normal, metallic/roughness and occlusion remain
linear data. Shadow alpha and geometric picking keep the [material contract](../reference/materials-lighting.md).

## Explicit distance LOD

Attach `engine.lod@1` to a mesh or primitive entity:

```json
{ "min_distance": 10, "max_distance": 50 }
```

The lower threshold is inclusive and the upper is exclusive. Omitted/null
`max_distance` is unbounded. Authored finite thresholds satisfy
`0 <= min_distance < max_distance <= 1000000`. Distance is measured in world
metres from the active render camera to the entity's composed world origin.

Represent one object with sibling geometry entities at the same origin and
adjacent ranges, for example `[0,10)`, `[10,50)`, `[50,infinity)`. Each sibling can
use different mesh assets, materials or primitives. Existing declared mesh asset
references keep every tier in exports. The renderer selects the same tier for
color, shadow casting and picking; picking returns that representation's stable
entity UUID. Camera selection never writes the authored `Presentation.active`
field or disables collision/game systems. The range applies only to the owner's
3D geometry, not its children, light, sprite or particle emitter.

There is no mesh simplifier, automatic geometric-error metric, crossfade,
hysteresis, hierarchy-level LOD or streamed asset eviction in this contract.
All declared tiers load normally. Adjacent windows intentionally have one exact
owner at a threshold; overlapping authored windows intentionally show both.

## Shared-geometry instancing

The renderer already groups opaque and masked draws globally by geometry,
material binding and skin palette. Compatible entities share one instanced GPU
draw with independent transform, normal matrix, color and material factors.
The same batch feeds every shadow pass. No additional gameplay component is
needed. Picking tests each entity and returns stable UUIDs, with UUID ties for
equal distances. Distance LOD filters entities before grouping.

`mesh_batches` reports `instances`, `draw_batches`, and `lod_culled_entities` for
the last frame. Fifty thousand expanded primitive instances are admitted at most.
Blended primitives remain separate draws, composed by stable sorting or opt-in [weighted transparency](../reference/area-transparency.md).
Different skin palettes and nonzero actor morph samples require distinct vertex
or palette bindings and therefore do not share those draws. These counters are
observations, not claims about performance on a particular GPU.

## Morph rendering

Up to thirty-two source-ordered morph targets are sampled in mesh-local space
**before skinning**. An entity's `engine.morph_weights@1` overrides the selected
primitive's imported node/mesh default weights. Counts must match exactly; weights
are finite in `[-8,8]`. Normals and tangents normalize after delta accumulation,
and malformed/singular results fail admission rather than enter GPU uniforms.

Color, every shadow pass, CPU bounds and triangle picking use the same morphed
vertices. Each nonzero actor sample uploads an immutable vertex buffer; this
portable CPU path works on both backends without floating texture/storage-buffer
requirements. At most two million nonzero-morphed vertices are admitted per frame,
and retained morph deltas count toward the existing 128 MiB CPU/GPU mesh cache.
The `morphs` capability record reports sampled vertices and uploads. This does not
claim GPU morph blending, upload caching or animation-wide conservative bounds.
Morph targets or mesh/node default weights, including zero weights, never enter
the legacy reflected/sheared static-transform fallback. Such assets must satisfy
the shared transform contract; the baked compatibility path cannot discard their
deformation semantics.

## Custom 2D sprite shaders & WGSL standard library prelude

Bounded authored WGSL programs (`engine_assets::material_program`) support three
domains — `Surface` (`material_effect`), `Post` (`post_effect`), and `Sprite`
(`sprite_effect`) — validated through `naga` (`ValidationFlags::all()`) and
WebGL2 GLSL ES 300 portability translation. When `engine_assets` is compiled
without the optional `shader-compiler` feature (`--no-default-features`),
program compilation returns a structured `feature_disabled` diagnostic cleanly.

- **Built-in WGSL stdlib prelude (`crates/engine_assets/src/material_program/stdlib.wgsl`)**:
  Automatically injected into `Surface`, `Post`, and `Sprite` programs without
  consuming the author's `MAX_PROGRAM_FUNCTIONS` (`16`) limit or inflating
  expression counts for unused helpers (redefining a reserved helper produces a
  source-located `material_source_restricted` diagnostic):
  `engine_hash21`, `engine_value_noise2d`, `engine_fbm2d` (unrolled 4-octave
  loop-free FBM), `engine_sdf_circle`, `engine_sdf_box`, `engine_hsv_to_rgb`,
  `engine_rgb_to_hsv`, `engine_fresnel`, `engine_remap`, `engine_palette_cos`,
  and `engine_dither_bayer4`.
- **Custom 2D sprite domain (`ProgramDomain::Sprite`, `"domain": "sprite"`)**:
  Defines `sprite_effect(input: SpriteInput) -> SpriteOutput` and
  `sprite_default(input: SpriteInput) -> SpriteOutput` where
  `SpriteInput { base_color: vec4<f32>, uv: vec2<f32>, world_position: vec2<f32>, time_seconds: f32, tint: vec4<f32> }`
  and `SpriteOutput { base_color: vec4<f32>, emission: vec3<f32> }`. Vertex
  deformation is rejected (`sprite_vertex_contract`), and `SceneRenderer` admits
  sprite shaders on 2D sprite/tilemap entities (alpha, additive, cutout; LDR and
  HDR) while rejecting domain mismatches on 3D meshes, shapes, trails, or
  particles.
- **Bounded LRU sprite pipeline cache (`crates/engine_render/src/renderer_sprite_programs.rs`)**:
  Caches compiled `SpritePipelines` by SHA-256 `(wgsl, hdr)` key up to
  `DEFAULT_SPRITE_PIPELINE_CACHE_CAPACITY = 32` with deterministic LRU eviction
  and exposes `SceneRenderer::sprite_pipeline_cache_stats()`.

## Verification

Run focused checks before browser evidence:

```sh
cargo test -p engine_render -p engine_model --locked
cargo clippy -p engine_render --target wasm32-unknown-unknown --features webgl --locked -- -D warnings
```

The renderer suite validates WGSL and GLSL ES 300 translation, atlas face
orientation/capacity, material UV/occlusion uniform packing, exact distance window
boundaries and morph-before-skin deformation. Assets tests cover malformed imports.
Shader translation and CPU tests are not GPU execution evidence.

After rebuilding matching native and Wasm applications, serve the isolated source
fixture using an unused task-owned port:

```sh
python3 scripts/serve-render-capabilities.py --port 4194 --web web
```

Open `/render-capabilities.html?backend=webgpu` and then `?backend=webgl`. Buttons
provide point/spot shadow counterfactuals, UV0/UV1, transformed UVs, ambient
occlusion off/on, morph weights zero/one, adjacent distance LOD and sixty-four
shared instances. The visible readout records the actual backend, selected pick,
feature counters and exact unchanged complete simulation state. It creates only
isolated editor-mode scenes through public Wasm APIs; it does not run gameplay,
edit a project, play audio or start a browser automatically. Retain screenshots
and observed readouts as evidence for the recorded build.

## Streamed static detail

[Mesh detail](../reference/mesh-lod.md) adds guarded source simplification and
`engine.mesh_lod@1`: two to four immutable static representations, background
loading with a retained base, complementary distance dithering and geometric
picking of the dominant resident level. This is separate from the original
`engine.lod@1` visibility windows. Physics never follows camera detail.

## Built-in deterministic game-feel post FX & 2D soft-shadow penumbra

`PostProcessSettings` (`crates/engine_model/src/render_pipeline.rs`) includes
four optional `#[serde(default)]` game-feel effects (each validated within
`[0.0, 1.0]` and omitted on serialization when `0.0` for legacy JSON parity):

- `vignette`: smooth radial edge darkening toward frame corners.
- `chromatic_aberration`: subtle radial RGB channel separation near screen edges.
- `film_grain`: deterministic UV + time hash grain (zero RNG state; bit-exact
  across runs and native/Wasm).
- `crt_scanlines`: retro horizontal scanline modulation.
- `sharpen`: single-pass 5-tap Contrast-Adaptive Sharpening (CAS-lite)
  packed into `ToneSettings.ssao_eye.w` (zero extra uniform bytes, WebGPU +
  WebGL2 GLSL ES 300 portable, clamped texel bounds, ringing-free adaptive local
  min/max contrast boost; gated on `sharpen > 0.0` so `0.0` stays 100% bit-exact).
- `dither`: optional boolean (`false` default, omitted on
  serialization when `false`) enabling Jorge Jimenez Interleaved Gradient Noise
  (IGN) triangular-PDF 8-bit sRGB debanding packed into
  `ToneSettings.ssao_forward.w` (zero extra uniform bytes, WebGPU + WebGL2 GLSL
  ES 300 portable, bit-exact passthrough when `false`).
- `bloom.knee`: optional `f32` in `0.0..=1.0` on `BloomSettings`
  (`0.0` default, omitted on serialization when `0.0`) enabling hue-preserving
  quadratic soft-knee HDR bloom extraction packed into `ToneSettings.tint.w`
  (zero extra uniform bytes, WebGPU + WebGL2 GLSL ES 300 portable, 100%
  bit-exact passthrough when `0.0`).

All pack cleanly into the 16-byte-aligned post-process uniform block
(WebGPU + WebGL2 GLSL ES 300 portable) with a zero-overhead fast skip when at
their defaults so existing renders stay bit-for-bit identical.

In 2D lighting (`sprites.wgsl`), occluder soft shadows (`engine.light2d@1.soft_radius > 0.0`)
blend shadow boundaries smoothly across the occluder edge rather than producing
harsh binary cutoffs, while keeping `soft_radius == 0.0` crisp and bit-exact
with legacy hard shadows. See [2D lighting](../reference/lighting2d.md).

## 3D depth-buffer SSAO, height fog, analytic IBL specular & soft PCF shadows

`engine.render_pipeline@1` (`crates/engine_model/src/render_pipeline.rs`) provides
four backwards-compatible 3D atmosphere and depth-shading controls. Every
new block defaults to a zero-overhead pass-through and is omitted on
serialization at its default so existing scenes retain 100% bit-exact pixel
parity across WebGPU and WebGL2 GLSL ES 300:

- **Depth-buffer SSAO & bilateral edge-preserving denoise (`post.ssao`)**:
  `SsaoSettings { enabled: bool, radius: f32, bias: f32, intensity: f32 }`
  (`enabled: false`, `radius: 0.5` in `0.05..=4.0`, `bias: 0.025` in
  `0.0..=0.5`, `intensity: 1.0` in `0.0..=2.0`). Samples the primary opaque
  depth buffer with a deterministic 8-direction golden-angle depth-horizon
  kernel to darken concave 3D creases and corners, paired with a
  WebGPU + WebGL2 portable depth-aware bilateral cross-filter in `tone.wgsl`
  (IGN rotation + neighbor depth-similarity weights) that smooths creases while
  preventing dark AO halos from bleeding across sharp depth silhouettes, and
  bypassing the pass completely (100% bit-exact no-op) when
  `!ssao.enabled || ssao.intensity == 0.0`.
- **Height-based exponential fog, foreground fog start distance & aerial-perspective sun scatter (`environment.fog`)**:
  `FogSettings { height_falloff: f32, base_height: f32, sun_scatter: f32, start_distance: f32 }`
  (`height_falloff: 0.0` in `0.0..=2.0`, `base_height: 0.0` in
  `-10000.0..=10000.0`, `sun_scatter: 0.0` in `0.0..=2.0`,
  `start_distance: 0.0` in `0.0..=10000.0`, each omitted on serialization at
  its default; preserves existing `environment.fog_color` and
  `environment.fog_density`). When `start_distance > 0.0` (packed into a spare
  `.w` lane on `_engine_Camera` at zero extra uniform bytes), exponential fog
  subtracts `start_distance` (`max(sqrt(eye_dist_sq) - fog_start, 0.0)`) so
  foreground subjects remain crisp and haze-free while distant scenery fogs
  naturally (`start_distance == 0.0` stays 100% bit-exact across WebGPU and
  WebGL2 GLSL ES 300). When `height_falloff > 0.0`, `arena.wgsl`
  modulates fog density by `exp(-max(world_pos.y - base_height, 0.0) * height_falloff)`
  so low valleys gather mist while elevated landmarks remain clear. When
  `sun_scatter > 0.0` and `fog_density > 0.0`, `arena.wgsl` adds a directional
  Mie-like forward in-scattering lobe (`pow(max(dot(view_ray, sun_dir), 0.0), 8.0) * sun_scatter`)
  so distant geometry toward the sun warms atmospherically while geometry away
  from the sun retains the base fog color (`sun_scatter == 0.0` stays 100%
  bit-exact across WebGPU and WebGL2 GLSL ES 300).
- **Analytic sky/ground hemisphere IBL specular (`environment.ibl_specular`), hemisphere ambient GI bounce (`environment.hemisphere_ambient`) & geometric specular AA (`environment.specular_aa`)**:
  - `ibl_specular`: `f32` in `0.0..=4.0` (default `0.0`). Evaluates procedural
    zenith / horizon / ground-bounce reflection along `reflect(-V, N)` weighted
    by roughness, metallicity, and Schlick Fresnel `F0` without requiring an
    external cubemap.
  - `hemisphere_ambient`: `f32` in `0.0..=1.0` (default `0.0`, omitted on
    serialization at `0.0`). Blends PBR diffuse ambient lighting between scalar
    `environment.ambient` (`0.0`, 100% bit-exact legacy output) and a
    sky-to-ground hemisphere gradient (`sky_ground` → `sky_horizon` →
    `sky_zenith` modulated by ambient luminance) for warm ground bounce and
    cool sky fill on 3D surfaces.
  - `specular_aa`: `f32` in `0.0..=1.0` (default `0.0`, omitted on serialization
    at `0.0`). Applies Kaplanyan/Toksvig screen-space geometric specular
    anti-aliasing using `dpdx(n)` / `dpdy(n)` normal variance to widen GGX
    roughness on high-curvature edges and eliminate specular fireflies (WebGPU +
    WebGL2 GLSL ES 300 portable, 100% bit-exact at `0.0`).
  - `contact_shadow`: `f32` in `0.0..=1.0` (default `0.0`, omitted on
    serialization at `0.0`, packed into `_engine_Camera.env_fx.z` with zero
    uniform struct layout changes). Applies deterministic near-ground ambient
    contact occlusion for low-height surfaces with downward/grazing normals so
    characters, pillars, and props feel physically grounded even when
    directional shadows are disabled or on lightweight WebGL2 (WebGPU + WebGL2
    GLSL ES 300 portable, 100% bit-exact no-op at `0.0`).
  - `edge_glow`: `f32` in `0.0..=1.0` (default `0.0`, omitted on serialization
    at `0.0`, packed into `_engine_Camera.env_fx.w` with zero uniform struct
    layout changes). Opt-in stylized Fresnel ambient silhouette rim glow on
    non-splatmap PBR meshes; disabled by default so realistic street, interior,
    and architectural views are never washed out (WebGPU + WebGL2 GLSL ES 300
    portable, 100% bit-exact no-op at `0.0`).
- **3D soft 9-tap PCF shadow radius & 2-cascade directional shadow maps (`environment.shadow`)**:
  - `pcf_radius`: `f32` in `0.0..=4.0` (default `1.0`). Scales the 9-tap
    percentage-closer filter kernel in `arena.wgsl` cleanly while preserving
    legacy sharpness at `1.0`.
  - Backwards-compatible 2-cascade directional shadow map controls
    on `ShadowSettings` (each omitted when default):
    - `cascades: u32` (`1..=2`, default `1`; `1` preserves zero extra shadow
      passes and exact legacy output).
    - `cascade_split: f32` (`0.1..=0.9`, default `0.35` — fraction of shadow
      radius assigned to the high-density near cascade centered around the
      active camera/view focus, texel-snapped when `snap` is true).
    - `cascade_blend: f32` (`0.0..=0.5`, default `0.1` — smooth transition
      margin blending near and far cascade shadow factors near the split
      boundary).
    Both WebGPU and WebGL2 GLSL ES 300 remain portable via `naga` validation.
  - **Directional shadow cascade frustum culling**: during each
    `Directional shadow depth` cascade pass, `engine_render` conservatively
    culls shadow-casting 3D mesh/shape batches whose world AABB lies strictly
    outside the active cascade's `FrustumPlanes::new(light_projection)` (never
    culling skinned or vertex-deformed casters whose bounds can expand),
    keeping visible shadows 100% pixel-identical while skipping off-frustum
    draws and reporting `shadow_culled_draws` in `frame_stats` /
    `capabilities_json()`.
  - **Main-camera 3D frustum culling & 8× anisotropic 3D filtering**:
    `engine_render` generalizes conservative `world_bounds` across all static
    3D batches (leaving skinned, morphed, and vertex-deformed batches unculled)
    and culls off-frustum batches and multi-instance runs against
    `FrustumPlanes::new(view_projection)` across the opaque pass, outline /
    soft-depth prepass, and transparent pass. `capabilities_json()["culling"]`
    reports `{ main_culled_draws, main_culled_instances, shadow_culled_draws,
    shadow_culled_instances, local_shadow_culled_draws,
    local_shadow_culled_instances }` (plus 2D sprite/tilemap viewport
    frustum culling `sprite_culled_quads`, testing each quad's world-space AABB
    against `FrustumPlanes` before GPU instance upload without altering visible
    painter order or picking, 3D decal & trail viewport frustum
    culling `decal_culled_draws` / `trail_culled_strips` completing frustum
    culling coverage across every render primitive class while keeping visible
    decals/trails bit-exact, and conservative particle frustum culling
    `particle_culled_instances` skipping off-screen billboard/mesh particle
    staging without culling stretched or non-finite instances) alongside existing `shadows` fields. Linear
    mipmapped 3D material samplers enable `anisotropy_clamp: 8` on non-`Gl`
    backends (keeping `1` on WebGL2 `Backend::Gl` and on all `Nearest`,
    pixel-art, UI, LUT, and shadow samplers for bit-exactness), reported as
    `capabilities_json()["anisotropy_clamp"]`.
  - **Front-to-back 3D opaque Early-Z draw ordering**: for non-`flat_2d`
    3D views, `order_opaque_batches_front_to_back` in
    `crates/engine_render/src/renderer_view_pass.rs` deterministically sorts
    opaque batches with `world_bounds` closest to the camera first so hardware
    Early-Z rejects occluded fragment shading, while leaving 2D/flat painter
    order, alpha-blended/transparent passes, and shadow passes untouched.
    `capabilities_json()["culling"]` reports `"opaque_front_to_back": true` and
    `"opaque_sorted_draws"`.
  - **Smooth 10% directional shadow box edge fade & zero-alloc `group_lists` scratch pool**:
    `arena.wgsl` smoothly fades directional shadow occlusion toward `1.0` across
    the outermost 10% border of the active directional shadow box (`edge = max(abs(ndc.x), abs(ndc.y))`
    in `0.9..=1.0`, or far cascade border in 2-cascade mode) so distant ground
    avoids hard square shadow cutoffs while keeping everything inside
    `edge <= 0.9` bit-exact. `renderer_view_pass.rs` recycles dynamic batch
    `group_lists` buffers inside `ViewContainers` (bounded by
    `staging::PER_BUFFER_LIMIT`) so steady-state frames incur zero `group_lists`
    heap allocations; transparent 3D back-to-front sort scratch vectors on
    `SceneRenderer` are recycled the same way with bit-exact draw order.
- **Cinema AgX & Reinhard tone mapping (`post.tone_mapping`) & built-in procedural color-grading LUT presets (`post.lut_preset`)**:
  `ToneMapping` (`crates/engine_model/src/render_lut.rs`) supports four
  `snake_case` modes — `aces` (default, omitted on serialization), `agx`
  (canonical inset 3×3 matrix, log2 normalization `[-12.47393, 4.026069]`,
  6th-order contrast sigmoid, outset 3×3 matrix preserving high-intensity HDR
  highlights `> 4.0` without hue skew), `reinhard` (`c / (1 + c)` monotonic
  compression), and `none` (bypass for palette-exact pixel mode). All four run
  portably in `tone.wgsl` across WebGPU and WebGL2 GLSL ES 300 while keeping
  `aces` and `none` bit-exact. Opt-in `post.lut_preset`
  (`LutPreset`: `none` default omitted on serialization, `cinematic_warm`,
  `cool_noir`, `vibrant_arcade`, `golden_hour`, `crisp_daylight`; mutually
  exclusive with explicit `post.lut`), synthesizing deterministic 16³ (256×16
  RGBA8) sRGB color-grading strips lazily cached once per preset on
  `lut::Pipeline` and fed directly into the existing GPU LUT pass (reported in
  `capabilities_json()["tone"]["lut_preset"]` with `palette_exact == false`).
- **Procedural 3D sky dome, clouds & starfield (`environment.sky`)**: Opt-in
  `SkySettings { enabled: bool, zenith_color: [f32; 3], horizon_color: [f32; 3], ground_color: [f32; 3], sun_disc_size: f32, sun_disc_intensity: f32, cloud_coverage: f32, cloud_density: f32, cloud_speed: f32, star_intensity: f32 }`
  on `EnvironmentSettings` (default `enabled: false`, omitted when default;
  linear RGB colors in `[0.0, 1.0]`, `sun_disc_size` in `0.0..=15.0` degrees,
  `sun_disc_intensity` in `0.0..=20.0`). Rendered by a WebGPU + WebGL2 portable
  fullscreen pass (`crates/engine_render/src/sky.wgsl`, `renderer_sky.rs`) at
  far depth (`z = 1.0`, `CompareFunction::LessEqual`, depth writes off,
  completely bypassed when `!sky.enabled`), reconstructing the world ray from
  `inverse_view_projection` with an anti-aliased HDR sun disc aligned to
  `-normalize(light_direction)`. When `sky.enabled && ibl_specular > 0.0`,
  `arena.wgsl` synchronizes its analytic hemisphere reflection colors directly
  with the authored `zenith_color`, `horizon_color`, and `ground_color` so
  glossy metallic 3D surfaces reflect the active sky dome alongside
  `height_falloff` fog. When `environment.fog.sun_scatter > 0.0`,
  `sky.wgsl` also renders a WebGL2-safe (`s^8`) Mie-like atmospheric solar halo
  around the sun disc matching `arena.wgsl`'s directional fog in-scattering
  while staying bit-exact at `sun_scatter == 0.0`. Optional
  procedural 3D sky clouds (`cloud_coverage` in `0.0..=1.0`, default `0.0`;
  `cloud_density` in `0.0..=2.0`, default `0.75`; `cloud_speed` in `0.0..=2.0`,
  default `0.0`; each omitted on serialization at its default) evaluate a
  3-octave WebGPU + WebGL2 portable value-noise FBM layer across the upper
  hemisphere (`up > 0.015`) with horizon fade and sun-facing silver lining,
  staying 100% bit-exact at `cloud_coverage == 0.0`. Optional
  procedural night stars (`star_intensity` in `0.0..=4.0`, default `0.0`,
  omitted on serialization at `0.0`, packed into `SkyUniforms.clouds.w` at zero
  extra uniform bytes) render deterministic, WebGPU + WebGL2 portable
  upper-hemisphere stars with horizon fade and cloud-alpha occlusion while
  staying 100% bit-exact at `star_intensity == 0.0`.

In Browser Studio, the **Effects** tab (`#effects-panel`, `web/effects-panel.js`)
provides live sliders and selectors for `post.tone_mapping` (`aces`, `agx`,
`reinhard`, `none`), `post.lut_preset` (`#fxLutPreset`: `none`,
`cinematic_warm`, `cool_noir`, `vibrant_arcade`, `golden_hour`,
`crisp_daylight`), `vignette`, `chromatic_aberration`, `film_grain`,
`crt_scanlines`, `post.sharpen` (`#fxSharpen`), `post.bloom.knee` (`#fxBloomKnee`),
`post.dither` (`#fxDither`), `post.ssao`, `environment.fog.height_falloff`,
`environment.fog.sun_scatter` (`fxFogSunScatter`),
`environment.fog.start_distance` (`#fxFogStart`), `environment.ibl_specular`,
`environment.hemisphere_ambient` (`#fxHemisphereAmbient`),
`environment.specular_aa` (`#fxSpecularAa`),
`environment.contact_shadow` (`#fxContactShadow`),
`environment.edge_glow` (`#fxEdgeGlow`),
procedural Sky Dome presets (`daylight`, `golden_hour`, `twilight`, `overcast`,
`starlit_night`), sky cloud & starfield sliders (`#fxSkyCloudCoverage`,
`#fxSkyCloudDensity`, `#fxSkyCloudSpeed`, `#fxSkyStars`),
and `environment.shadow.{cascades, cascade_split, cascade_blend}` controls
alongside a visual Bezier ease / particle curve preview (`linear`, `ease_in`,
`ease_out`, `ease_in_out`, `punch_out`, `bell`) that commits guarded
`engine.render_pipeline@1` edits. See `examples/sky-citadel/` for a standalone
3D vertical slice exercising SSAO, height fog, aerial-perspective `sun_scatter`,
analytic IBL specular, soft 9-tap PCF shadows, procedural sky dome with
drifting clouds (`cloud_coverage: 0.42`, `cloud_density: 0.85`,
`cloud_speed: 0.12`), PBR
clearcoat crystal materials (`clearcoat: 0.85`, `clearcoat_roughness: 0.08`),
Fresnel rim sentinel accent (`rim: 0.65`), soft-knee HDR bloom (`knee: 0.35`),
CAS-lite `sharpen: 0.2`, IGN `dither: true`, and live `engine.script@1` entities
together.

## Hardware 4× MSAA, HDR GGX Split-Sum IBL, Translucency/Transmission, Bokeh DoF & Contact Shadows

Wave 17 extends the portable WebGPU + WebGL2 GLSL ES 300 pipeline with five opt-in visual capabilities (all omitted on serialization at their defaults so existing scenes remain 100% bit-exact):

- **4× Hardware MSAA (`engine.render_pipeline@1.msaa`)**: set `msaa: 4` (default `1`) to render opaque, cutout, sky, sprite, trail, decal, particle, and blended passes into 4× multisampled `color_msaa`/`depth_msaa` attachments resolved into the target color buffer (lazily allocating 4× pipelines on demand so `msaa: 1` incurs zero overhead; incompatible with pixel mode and weighted OIT; gracefully falls back to `1` on adapters lacking 4× format support and reports actual `msaa_samples` in `capabilities_json()`).
- **Radiance `.hdr` Loader & Pre-Filtered GGX Split-Sum IBL (`engine_assets::hdr`, `SceneRenderer::admit_hdr_environment`)**: pure-Rust zero-dependency Radiance RGBE `.hdr` decoder (uncompressed, legacy RLE, and adaptive new-style RLE; bounded to 32 MiB and 4096×2048) paired with a deterministic 2D GGX BRDF integration LUT (`@group(2) @binding(27..=28)`), linear HDR spherical-harmonics irradiance (`analyze_hdr`), and importance-sampled GGX roughness-prefiltered equirectangular mip chains (`Rgba16Float` when filterable, RGBM `Rgba8Unorm` fallback otherwise).
- **Backlit Subsurface Translucency & Physical Glass/Water Transmission (`engine.material@1`)**:
  - `translucency` (`0.0..=1.0`, default `0.0`): view-dependent backlit subsurface scattering across directional and local lights for foliage, skin, wax, and crystal.
  - `transmission` (`0.0..=1.0`, default `0.0`) & `ior` (`1.0..=2.5`, default `1.5`): physical dielectric Fresnel `F0 = ((ior - 1)/(ior + 1))^2`, refracted environment/sky sampling (`refract(-V, N, 1/ior)`) with Beer-Lambert color absorption, and grazing Fresnel alpha modulation.
- **Linear-HDR Bokeh Depth of Field (`post.dof`)**: `DofSettings { enabled, focus_distance, focus_range, max_blur }` performs a 12-tap IGN-rotated Vogel-disc bokeh gather in linear HDR space before tone mapping with depth-aware foreground-bleed protection.
- **Depth-Raymarched Screen-Space Contact Shadows (`post.contact_shadows`)**: `ContactShadowSettings { enabled, length, thickness, intensity }` marches 8 IGN-jittered depth-buffer steps from each visible surface toward the active directional sun (`-light_direction`), grounding characters and props across elevated decks, stairs, and terrain without shadow-map peter-panning.

## Configurable Resource Limits (`[limits]`) & GPU Texture LRU Eviction

Projects can tune texture, mesh, export, and animation authoring budgets in `engine.toml` via target-aware presets (`web`, `desktop`, `high`) plus optional per-field overrides — keeping true GPU/UBO hardware limits (`MAX_LIGHTS = 16`, 256-joint skinning UBO, adapter `max_texture_dimension_2d`) separate from content budgets:

```toml
[limits]
preset = "desktop"        # "web" | "desktop" | "high"
texture_cache_mb = 512    # 16..=4096 (default: 256 web, 512 desktop, 1024 high)
mesh_cache_mb = 512       # 16..=4096
max_texture_dimension = 4096 # 256..=8192 (clamped to adapter max)
max_decoded_texture_mb = 64  # 4..=256 (fits 4096x4096 RGBA8 = 64 MiB)
lru_evict_textures = true    # evict inactive textures automatically when full
max_export_mb = 1024         # 16..=4096
```

- **Unified 4K texture & 256-joint/256-clip rig limits**: `engine_assets` and `engine_render` align 4096×4096 RGBA8 decoded limits (`16,777,216` pixels / 64 MiB), and `engine_animation` aligns `MAX_JOINTS = 256`, `MAX_RIG_CLIPS = 256`, and `MAX_RIG_KEYS = 1,048,576` across JSON and `KRIG2` binary clip banks.
- **Automatic LRU texture eviction**: `SceneRenderer::set_resource_limits` applies budgets at runtime and, when `lru_evict_textures` is enabled (default), automatically evicts least-recently-used inactive external textures (never touching textures drawn in the active frame) before rejecting an import. Active budgets and `textures.lru_evictions` are observable via `capabilities_json()`.

## Native Desktop Performance Pipeline

On native desktop and compute-capable adapters, Kiln layers six presentation-only
optimizations over the portable WebGPU/WebGL2 contract without altering
simulation determinism, checkpoint hashes, or WebGL2 fallback behavior:

1. **Non-blocking GPU timestamp pass profiler, `GpuFrameStats`, `flagship_gpu_bench` & dynamic resolution scaling (DRS)** (`crates/engine_render/src/gpu_profiler.rs`, `crates/engine_render/src/dynamic_resolution.rs`, `crates/engine_render/examples/flagship_gpu_bench.rs`):
   double-buffered `TIMESTAMP_QUERY` ring using both `RenderPassTimestampWrites`
   and `ComputePassTimestampWrites` (`GpuProfiler::begin_compute_pass`) to read
   back per-pass compute and render timings (`cull_ms`, `z_prepass_ms`,
   `lighting_25d_ms`, `shadows_ms`, `opaque_ms`, `sky_ms`, `transparent_ms`,
   `post_ms`, `total_ms` in `GpuPassTimings`) via non-blocking `map_async` +
   `Poll` (zero-overhead no-op on WebGL2 and unsupported adapters). Combined
   with draw, indirect, culling, and meshlet counters in zero-alloc
   `GpuFrameStats` (`draw_calls`, `indirect_draws`, `culled_instances`,
   `meshlets_drawn`, `pass_timings`) exposed via
   `SceneRenderer::gpu_frame_stats()`, `capabilities_json()["gpu_timings_ms"]`,
   and `capabilities_json()["gpu_frame_stats"]`, paired with opt-in
   `DynamicResolutionController` (`enabled: false` by default,
   `capabilities_json()["dynamic_resolution"]`). End-to-end real-GPU benchmarks
   across flagship scenes and 10k-object / 64-light stress workloads run via:
   ```sh
   cargo run --release -p engine_render --features native --example flagship_gpu_bench
   ```
2. **Surgical material invalidation & content-hashed shader module cache** (`crates/engine_render/src/renderer_assets.rs`, `crates/engine_render/src/shader_cache.rs`):
   updating, removing, or LRU-evicting a texture or mesh surgically removes only
   the material bind groups referencing that asset while retaining all unrelated
   bindings (`capabilities_json()["material_cache"]`), and `ShaderModuleCache`
   (`DEFAULT_SHADER_CACHE_CAPACITY = 64`) caches compiled `Arc<wgpu::ShaderModule>`
   handles by WGSL SHA-256 across material programs, post effects, sprite
   programs, and lazy MSAA pipeline builds (`capabilities_json()["shader_module_cache"]`).
3. **Parallel CPU skeletal skinning** (`crates/engine_render/src/parallel.rs`, `crates/engine_render/src/renderer_skin.rs`):
   evaluates skeletal joint palettes across native worker threads via the shared
   zero-dependency worker pool when multiple skinned actors update in a frame,
   while preserving exact single-threaded deterministic parity on Wasm.
4. **Pipelined double-buffered frame pool** (`crates/engine_desktop/src/native/pipelined_frame.rs`):
   decouples fixed-tick simulation snapshots from native GPU encoding and
   presentation using a bounded double-buffered presentation snapshot ring,
   overlapping CPU simulation work with GPU command execution while reusing
   per-frame snapshot buffers across frames.
5. **Z-prepass + Hi-Z occlusion culling** (`crates/engine_render/src/renderer_gpu_cull.rs`, `crates/engine_render/src/gpu_cull.wgsl`):
   feeds an early opaque depth prepass and hierarchical-Z depth pyramid into
   compute-driven frustum and occlusion culling on compute-capable adapters,
   skipping occluded static draws before fragment shading while keeping WebGL2
   on the portable frustum-culling path.
6. **Tiled Forward+ 256-light compute culling & deduplicated GPU material table** (`crates/engine_render/src/renderer_lighting.rs`, `crates/engine_render/src/material_table.rs`):
   compute-driven screen-space tile light culling scales punctual lighting up to
   256 active lights per frame on compute-capable adapters (preserving the
   16-light portable UBO contract on WebGL2), while `GpuMaterialTable` packs
   admitted PBR and toon parameters into a single persistent 512-byte-aligned
   storage buffer (`MAX_MATERIAL_TABLE_ENTRIES = 4096`) with deterministic
   content-addressed deduplication, free-list slot recycling, contiguous
   dirty-slot range coalescing (uploading zero bytes on unchanged steady-state
   frames), graceful zero-allocation disable on adapters without shader storage
   buffers, and live telemetry under `capabilities_json()["material_table"]`.

### Wave C & Wave D Desktop Performance Capabilities

Building on the six core subsystems above, Wave C and Wave D add six additional
presentation-only desktop throughput and startup optimizations while keeping
WebGL2 and fixed-tick simulation determinism unchanged:

- **Portable GPU mipmap generation (`crates/engine_render/src/gpu_mipmaps.rs`, `mipmap_blit.wgsl`)**:
  replaces CPU box-filter mip pyramid construction with lazy fullscreen-triangle
  render-pass blits (`RENDER_ATTACHMENT` on both `Rgba8UnormSrgb` and
  `Rgba8Unorm`, leveraging hardware sRGB-to-linear filtering) across Metal,
  DX12, Vulkan, WebGPU, and WebGL2, reporting `generated_textures` and
  `generated_mips` under `capabilities_json()["gpu_mipmaps"]`.
- **Half-resolution bilateral screen-space contact shadows (`crates/engine_render/src/tone.wgsl`, `renderer_tone.rs`)**:
  executes screen-space sun contact-shadow raymarching alongside SSAO in the
  shared half-resolution pass and applies a depth-aware edge-preserving
  bilateral upsample before tone mapping, eliminating full-resolution per-pixel
  raymarch cost while preserving crisp silhouette edges and zero-overhead
  bypass when disabled.
- **Overlapped background simulation (`AsyncSimDriver`) & `KPLC1` persistent disk `wgpu::PipelineCache` (`crates/engine_desktop/src/native/async_sim.rs`, `pipeline_cache_disk.rs`)**:
  `AsyncSimDriver` runs fixed-tick simulation stepping and read-only frame
  extraction on a dedicated `"kiln-sim-worker"` thread backed by a 3-slot
  `PipelinedFrameChannel` so CPU simulation overlaps GPU command submission in
  exact FIFO order; `KPLC1` persists SHA-256-verified, symlink-safe driver
  pipeline cache blobs (capped at 32 MiB and keyed by adapter, driver, and
  shader fingerprint) to cut cold-start pipeline compilation stalls.
- **Shared static geometry mega-buffer**:
  packs immutable static mesh vertices and indices into shared contiguous GPU
  vertex/index buffers with deterministic sub-allocation and base-vertex/first-index
  offsets, reducing per-draw vertex/index buffer rebinds and enabling wider
  coalesced `multi_draw_indexed_indirect` batches on desktop adapters while
  falling back cleanly to per-mesh buffers on constrained backends.
- **Opt-in bindless texture descriptor table**:
  gates `TEXTURE_BINDING_ARRAY` / non-uniform sampled texture indexing behind
  explicit adapter feature detection so native desktop backends can index
  resident material textures from a shared descriptor table instead of rebinding
  per-material texture groups, degrading cleanly to standard per-material bind
  groups on WebGL2 and adapters without bindless support.
- **GPU pre-skinning compute pass (`crates/engine_render/src/gpu_skinning.rs`, `skin_compute.wgsl`)**:
  evaluates the exact 4-weight affine skeletal matrix blend, inverse-transpose
  normal transform (with the `abs(det) >= 1e-12` singular guard), and linear
  tangent transform once per animated vertex in a single `@workgroup_size(64, 1, 1)`
  compute pass into a lazily grown `VERTEX | STORAGE | COPY_SRC` transient
  deformed vertex buffer (matching `Vertex`'s 88-byte layout byte-for-byte and
  zeroing `joints`/`weights` so shadow cascades, Z-prepass, outline prepass,
  and color passes can reuse the deformed slice without re-skinning).
  Auto-enabled on native compute-capable adapters (`max_storage_buffers_per_shader_stage >= 3`),
  gracefully `supported: false` on `wasm32`/WebGL2, toggleable via
  `SceneRenderer::set_gpu_pre_skinning_enabled`, and observable via
  `SceneRenderer::gpu_pre_skinning_stats()` and
  `capabilities_json()["gpu_pre_skinning"]`.

### Phase 1–4 Engine Performance Architecture

Across four staged engineering phases, Kiln optimizes the full desktop simulation
and rendering stack from ECS epochs through multi-core solvers, cache-friendly
runtime data structures, and retained GPU submission while preserving bit-exact
single-threaded/multi-threaded simulation determinism and portable WebGL2
fallback contracts:

#### Phase 1 — Fine-Grained Epochs, O(dirty) Physics & Lean Render/Feature Fast Paths

- **Fine-grained `EngineWorld` mutation epochs & zero-clone desktop loops**
  (`crates/engine_core/src/world.rs`, `crates/engine_desktop/src/native/window/mod.rs`,
  `crates/engine_desktop/src/native/resources.rs`): splits coarse world change
  tracking into dedicated `asset_ref_epoch`, `ui_mutation_epoch`, and
  `audio_mutation_epoch` counters so native window, UI, audio, and asset
  synchronization skip per-tick full-world scans, JSON roundtrips, and redundant
  clones on idle ticks; when the asset epoch does move, only entities whose
  asset-capable components were written are encoded again.
- **O(dirty) physics reconciliation & zero-QuickHull steady state**
  (`crates/engine_core/src/tick_dirty.rs`, `crates/engine_physics/src/reconcile.rs`,
  `crates/engine_physics/src/state.rs`, `crates/engine_physics2d/src/simulation.rs`):
  reconciles only entities mutated during the tick and caches built convex-hull
  and triangle-mesh shapes so steady-state ticks incur zero QuickHull or trimesh
  rebuilds.
- **Hardware depth-to-`soft_depth` blit & Z-only opaque shadow pipeline**
  (`crates/engine_render/src/depth_pack.wgsl`, `crates/engine_render/src/renderer_post.rs`,
  `crates/engine_render/src/renderer_pipelines.rs`): populates `soft_depth` from
  the primary hardware depth buffer via a fullscreen pack blit instead of
  re-rendering scene geometry, and introduces a depth-only opaque shadow pipeline
  that enables cross-material opaque shadow `multi_draw_indexed_indirect`
  coalescing.
- **Hardware-bilinear post, linear view-Z SSAO blur, fused Tone+LUT & direct swapchain compose**
  (`crates/engine_render/src/tone.wgsl`, `crates/engine_render/src/renderer_tone.rs`,
  `crates/engine_render/src/renderer_lut.rs`, `crates/engine_render/src/renderer_frame.rs`):
  leverages hardware bilinear sampling in post-process passes, runs the bilateral
  SSAO blur in linear view-Z space, fuses tone mapping with LUT color grading in
  one pass, and composes directly into the swapchain surface when no intermediate
  staging copy is needed.
- **GPU particle hash cache & rules idle fast-path**
  (`crates/engine_particles/src/gpu_particles.rs`, `crates/engine_features/src/rules.rs`):
  caches deterministic GPU particle emitter hashes across unchanged ticks and
  short-circuits `engine.rules@1` evaluation when no active rules or queued
  signals require work.

#### Phase 2 — 32-Core Work-Stealing, Deterministic Parallel Physics & Spatial Acceleration

- **32-core lock-free nested work-stealing pool**
  (`crates/engine_parallel/src/lib.rs`): `ParallelPool` scales native worker
  concurrency up to 32 threads (4 by default on Android and iOS) with lock-free
  nested work-stealing
  (`for_each_chunk`, `for_each_chunk_mut`, `try_map_chunks`, `try_map_indexed`),
  falling back cleanly to deterministic single-threaded execution on Wasm.
- **Deterministic Rapier 0.36 parallel solver**
  (`crates/engine_physics/src/parallel.rs`, `crates/engine_physics2d/src/parallel.rs`):
  enables Rapier 0.36's deterministic multi-threaded solver (`SIMD_WIDTH = 4`)
  for both 3D and 2D physics on native targets with bit-exact parity against
  single-threaded runs.
- **`ParallelWriteBuffer::set_by_handle` & reduced `FeaturesPlugin` `Trusted` barriers**
  (`crates/engine_core/src/world.rs`, `crates/engine_core/src/system_access/waves.rs`,
  `crates/engine_features/src/composition/runtime.rs`): supports direct
  handle-indexed parallel component writes without per-write string-UUID hashing,
  lifting sequential `Trusted` barriers across `FeaturesPlugin` into wider
  parallel execution waves while preserving canonical commit order.
- **Deterministic spatial hashes, parallel ORCA & parallel `SelfOnly` scripts**
  (`crates/engine_script/src/script_vm/host/stores.rs`,
  `crates/engine_script/src/script_vm/host/step.rs`,
  `crates/engine_features/src/perception/runtime.rs`,
  `crates/engine_navigation/src/crowd_avoidance.rs`,
  `crates/engine_physics/src/navigation_runtime.rs`,
  `crates/engine_physics2d/src/navigation2d_crowd.rs`): indexes spatial proximity
  lookups for `engine_script` (`find_nearest_entity`,
  `find_nearest_with_component`), perception sensors, and 3D/2D crowds in
  deterministic grid spatial hashes, and dispatches ORCA crowd avoidance and
  pure `SelfOnly` scripts concurrently across worker threads with bit-exact
  UUID-ordered outputs.

#### Phase 3 — Cache-Friendly ECS, SoA Animation/Particles, Two-Tier Physics & NavMesh Acceleration

- **`ArchetypeOrderIndex` & O(dirty) `TypedQuery<Write<T>>`**
  (`crates/engine_core/src/archetype_index.rs`,
  `crates/engine_core/src/typed_queries.rs`): caches sorted archetype iteration
  order per `topology_epoch` and tracks dirty component subsets so
  `TypedQuery<Write<T>>` avoids full-ECS rescans on steady-state ticks.
- **Flat SoA clip buffers, 65k-joint epoch-tracked `DenseRigTable` & multi-core animation**
  (`crates/engine_animation/src/animation.rs`,
  `crates/engine_animation/src/rig/dense.rs`,
  `crates/engine_animation/src/rig/runtime.rs`): packs keyframe tracks into flat
  Structure-of-Arrays buffers, caches up to 65,536 joints (`256 * MAX_JOINTS`) in
  an epoch-tracked `DenseRigTable`, and evaluates rig poses in parallel across
  worker cores via SoA `update_parallel`.
- **Two-tier persistent physics BVHs, incremental character caches & integer event-driven contacts**
  (`crates/engine_physics/src/queries.rs`, `crates/engine_physics/src/character.rs`,
  `crates/engine_physics/src/simulation.rs`, `crates/engine_physics2d/src/queries.rs`,
  `crates/engine_physics2d/src/state/pairs.rs`): separates static and dynamic
  colliders into persistent two-tier query BVHs, refreshes kinematic character
  query caches incrementally, and records contact pairs with integer handle keys
  and event-driven deltas.
- **Cohort SoA particles, NavMesh Region BVH/CSR/`O(T log T)` bake & typed runtime validation**
  (`crates/engine_particles/src/particles_pool.rs`,
  `crates/engine_particles/src/particles_runtime.rs`,
  `crates/engine_navigation/src/navigation_query.rs`,
  `crates/engine_navigation/src/navmesh_bake.rs`,
  `crates/engine_features/src/runtime_validation.rs`): lays out live CPU
  particles in cohort Structure-of-Arrays pools, accelerates navigation queries
  and baking via a Region BVH, CSR polygon adjacency, and an `O(T log T)` bake
  pipeline, and validates runtime component mutations in place with typed
  validators instead of JSON serialization roundtrips.

#### Phase 4 — Retained GPU Scene, Unified Shader Permutations & Bandwidth/Memory Compaction

- **Persistent Retained GPU Scene & static/dynamic shadow caster partitioning**
  (`crates/engine_render/src/retained_scene.rs`,
  `crates/engine_render/src/renderer_view_pass/shadows.rs`): retains per-entity
  GPU transforms and draw state across frames (`begin_retained_delta`,
  `upsert_retained_entity`, `update_retained_transform`,
  `remove_retained_entity`) with contiguous dirty-range upload coalescing
  (`coalesce_dirty_ranges`), and partitions static versus dynamic shadow casters
  so unchanged static casters skip per-frame CPU rebuild work.
- **Unified WGSL shader composer, specialized permutations, prefiltered LDR IBL & 1-MDI full-PBR bindless**
  (`crates/engine_render/src/renderer_program_shader.rs`,
  `crates/engine_render/src/renderer_pipelines.rs`,
  `crates/engine_render/src/renderer_ibl.rs`,
  `crates/engine_render/src/bindless_textures.rs`,
  `crates/engine_render/src/renderer_view_pass/batches.rs`): composes
  specialized WGSL shader permutations (`PbrBasic`, `PbrAdvanced`,
  `SplatmapTerrain`, `Toon`, `Unlit`) from the single unified `arena.wgsl`
  source, prefilters LDR sky/environment IBL maps for roughness-accurate glossy
  reflections, and collapses full-PBR opaque/cutout bindless draws into
  single-call `multi_draw_indexed_indirect` buckets paired with Tiled Forward+
  compute light culling.
- **Compact GPU bandwidth & CPU RAM layout**: minimizes per-frame GPU upload
  bandwidth and resident CPU scene memory via coalesced dirty-range instance
  writes, deduplicated shared GPU material and static mega-buffer tables, and
  recycled per-frame staging containers while preserving portable WebGL2 fallback
  behavior and exact simulation determinism.

### Phase 5–6 Engine & Rendering Architecture (Next-10×)

Phases 5 and 6 extend the native desktop simulation, animation, particle,
scripting, and GPU-driven rendering pipelines toward 10× higher entity and draw
throughput while keeping fixed-tick determinism, checkpoint identity, and
portable WebGL2 fallback behavior intact:

#### Phase 5 — Compact Geometry/Instances, Hybrid Retained Rendering, GPU Particles, SIMD/VAT Animation & Parallel Subsystems

- **Compact 40B static vertices, 96B GPU instances, 12B CPU mesh positions & lazy KTX2 decode**:
  tightens static GPU vertex layout to 40 bytes, compacts per-instance GPU data
  to 96 bytes, stores CPU picking/bounds mesh positions as compact 12-byte
  `[f32; 3]` streams, and defers KTX2 texture decoding lazily until first GPU
  admission.
- **Hybrid per-entity `RetainedScene`, static-backed shadow depth copy, MSAA 4× Hi-Z, GPU compute IBL & 4-tap IGN Poisson PCF**
  (`crates/engine_render/src/retained_scene.rs`,
  `crates/engine_render/src/renderer_view_pass/shadows.rs`,
  `crates/engine_render/src/hi_z.rs`,
  `crates/engine_render/src/ibl_prefilter.wgsl`,
  `crates/engine_render/src/renderer_ibl.rs`,
  `crates/engine_render/src/arena.wgsl`,
  `crates/engine_render/src/gpu_mipmaps.rs`):
  evolves `RetainedScene` to hybrid per-entity incremental tracking, caches
  unchanged static shadow casters in a static-backed shadow depth texture copied
  directly into each frame's shadow pass before dynamic casters render, extends
  Hi-Z pyramid mip0 construction to resolve `max(depth)` across MSAA 4× depth
  samples, offloads equirectangular IBL specular roughness prefiltering onto GPU
  compute (`ibl_prefilter.wgsl`), batches GPU mipmap generation, and replaces
  fixed 9-tap shadow filtering with an IGN-rotated 4-tap Poisson PCF kernel for
  smoother penumbrae at lower sample cost.
- **Auto-offloaded GPU compute particles & 48B compact particle instances**
  (`crates/engine_particles/src/particles_compact.rs`,
  `crates/engine_particles/src/particles_runtime.rs`,
  `crates/engine_render/src/renderer_gpu_particles.rs`,
  `crates/engine_render/src/renderer_particles.rs`):
  automatically offloads eligible non-colliding particle emitters onto GPU
  compute simulation on compute-capable adapters, packs per-particle render
  instances into compact 48-byte structs, and provides deterministic
  `particles_update_parallel` execution on the CPU path.
- **Packed `SkeletonPose`, 4-wide FMA-free SIMD pose evaluation, direct skin feed & Far-LOD VAT promotion**
  (`crates/engine_animation/src/skeleton_pose.rs`,
  `crates/engine_animation/src/simd_pose.rs`,
  `crates/engine_render/src/renderer_skin_pool.rs`,
  `crates/engine_core/src/vat_crowd.rs`,
  `crates/engine_render/src/renderer_moldpack/entities.rs`):
  packs joint TRS transforms into contiguous `SkeletonPose` buffers evaluated
  with deterministic FMA-free 4-wide SIMD math, streams skin palettes directly
  into pooled GPU buffers without intermediate clones, and promotes distant
  skinned crowd entities to Vertex Animation Texture (`engine.vat_crowd@1`)
  instancing at far LODs.
- **O(K) desktop interpolation, streaming cooked assets, parallel subsystems & typed register script VM**
  (`crates/engine_desktop/src/native/interpolation.rs`,
  `crates/engine_core/src/system_access/mod.rs`,
  `crates/engine_parallel/src/lib.rs`,
  `crates/engine_physics/src/reconcile.rs`,
  `crates/engine_physics2d/src/simulation.rs`,
  `crates/engine_navigation/src/`,
  `crates/engine_script/src/script_vm/eval/reg_vm.rs`,
  `crates/engine_script/src/script_vm/dense_vars.rs`):
  updates `DesktopVisualInterpolator` in O(K) dirty rows, eliminates physics
  invalidation cliffs via bounded O(k) dirty-handle reconciliation, caches 2D
  shadows and adds A* + O(1) flow-field horde steering, introduces mixed-world
  DirectLive validation and O(k) structural deltas, upgrades `engine_parallel`
  to `WorkerLocal` `AcqRel` pools with retained typed `ParallelWriteBuffer`
  slabs across UI/perception/rules/chunks, and accelerates `engine_script` with
  parallel AI crowds, zero-hash script caching, dense `entity_vars`, and a typed
  register VM.

#### Phase 6 — GPU-Driven Indirect/Meshlet Culling, 2.5D Forward+, Compute Uber-Post & Hot/Cold SoA ECS/Presentation

- **GPU-driven persistent `ObjectTable` 4B `object_id` culling & 64-triangle `MegaBuffer` meshlet culling**
  (`crates/engine_render/src/renderer_gpu_cull.rs`,
  `crates/engine_render/src/gpu_cull.wgsl`,
  `crates/engine_render/src/mega_buffer.rs`,
  `crates/engine_render/src/retained_scene.rs`,
  `crates/engine_render/src/arena.wgsl`):
  retains static and dynamic render objects in a persistent GPU `ObjectTable` +
  `MeshDesc` buffer updated via dirty-range uploads. A single flat compute cull
  pass performs frustum, Hi-Z occlusion, and distance LOD culling and scatters
  compact **4-byte `u32` `object_id`s** into `visible_object_ids` (24× less
  bandwidth than copying 96-byte instance structs) while incrementing indirect
  draw counts (`multi_draw_indexed_indirect_count` where supported, indirect
  fallback otherwise); the vertex shader fetches instance data directly from
  `ObjectTable` via `object_id`. Large static meshes (`>= 512` triangles) in
  `MegaBuffer` are clustered into 64-triangle meshlets (`MeshletDesc` bounding
  sphere + normal cone) and culled on GPU compute for per-meshlet frustum and
  normal-cone backface rejection. Meshlets, and GPU-joined draws for small
  shadow batches, are used only where the backend runs many indirect draws from
  one command (Vulkan and DX12). On Metal and WebGPU each would be encoded as a
  draw of its own, culled or not, so those backends draw whole meshes.
- **Depth-bounded 2.5D Forward+, SPD single-pass Hi-Z, LDS compute uber-post, compute Bloom & hardware 3D LUT + fused Tone/FXAA**
  (`crates/engine_render/src/tiled_lighting.rs`,
  `crates/engine_render/src/light_cull.wgsl`,
  `crates/engine_render/src/hi_z.rs`,
  `crates/engine_render/src/hiz_downsample.wgsl`,
  `crates/engine_render/src/renderer_post.rs`,
  `crates/engine_render/src/renderer_lut.rs`,
  `crates/engine_render/src/renderer_tone.rs`,
  `crates/engine_render/src/renderer_compose.rs`):
  runs 2.5D Forward+ light culling after the Z-prepass, computing tight
  per-tile LDS `[tile_min_z, tile_max_z]` bounds plus a 32-bit occupied depth
  slice bitmask (`tile_depth_mask`) to prune lights sitting in empty depth gaps
  between foreground and background geometry; generates Hi-Z mip pyramids via
  Single-Pass Downsampler (SPD) LDS compute (4–5 mips per dispatch, retaining
  MSAA 4× mip0 max-depth copy); fuses SSAO, half-resolution contact shadows, and
  bilateral blur into a single LDS compute uber-post pass using scalar
  projection reconstruction; dispatches dual-filter Bloom downsample/upsample in
  compute; upgrades native color-grading LUTs to hardware trilinear
  `texture_3d<f32>` sampling; and fuses Tone Mapping + 3D LUT + FXAA into a
  single compute pass when targeting an intermediate storage texture.
- **Hot/Cold SoA `OnDemandPresentation`, pre-resolved `ComponentWriteAccessor<T>`, `0` `Trusted` barriers in `FeaturesPlugin` & per-component Merkle `fast_state_hash`**
  (`crates/engine_core/src/on_demand_presentation.rs`,
  `crates/engine_core/src/on_demand_presentation/hot_soa.rs`,
  `crates/engine_core/src/canonical_hash/state.rs`,
  `crates/engine_core/src/world.rs`,
  `crates/engine_desktop/src/native/interpolation.rs`,
  `crates/engine_features/src/behavior/parallel.rs`,
  `crates/engine_features/src/composition/runtime.rs`,
  `crates/engine_physics/src/state.rs`):
  splits hot presentation transform streams (`world_matrices: Vec<[f32; 16]>`,
  `trs: Vec<HotTrs>`, `active: Vec<bool>`) out of cold ~600-byte `RenderEntity`
  rows inside `OnDemandPresentation` so `DirtyRows` transform ticks write
  contiguous cache-hot arrays and materialize/sync `&[RenderEntity]` lazily on
  demand with zero steady-state allocations (exposing read-only
  `presentation_hot_world_matrices()`, `presentation_hot_trs()`, and
  `presentation_hot_active()` getters consumed directly by
  `DesktopVisualInterpolator` with zero cold `RenderEntity` clones on
  transform-only ticks); introduces pre-resolved
  `ComponentWriteAccessor<'w, T>` (`world.component_write_accessor::<T>()` /
  `world.with_component_writer::<T, R>()`, wired as default in `horde_bench`)
  hoisting `ComponentId`, epoch flags, hierarchy/change-tracking metadata, and
  cached `QueryState<&mut T>` once per loop to eliminate per-entity `TypeId`
  HashMap lookups while preserving all mutation epochs and
  `BoundedDirtyHandleLog` tracking; migrates both `features.particles` and
  `features.behavior` (`crates/engine_features/src/behavior/parallel.rs`,
  retaining seamless `add_system` fallback for custom raw-`&mut EngineWorld`
  capabilities) to `add_parallel_write_system_when`, reducing `FeaturesPlugin`
  `Trusted` barriers to **`0`** (`8 → 4 → 2 → 1 → 0`); and accelerates
  per-tick checkpoint hashing via per-component Merkle leaves
  (`engine-merkle-entity-v2` / `engine-merkle-component-v1` with closed-tick
  leaf caching so unchanged multi-megabyte rigs and audio mixers skip
  re-hashing) plus `EngineBuilder::register_resource_fast_merkle_hash` and
  `PhysicsState::fast_merkle_hash` (direct binary hashing into SHA-256 while
  keeping `state_hash()` 100% bit-identical).
- **WebGL2 fallback parity**: on WebGL2 and constrained adapters without compute
  shaders, storage buffers, or 3D LUT/indirect extensions, Kiln seamlessly keeps
  `SceneBvh` + `RenderBundle` CPU frustum culling, standard whole-mesh static
  draws, the portable 16-light UBO path, fragment Bloom/SSAO/Contact/Tone
  passes with 2D-unwrapped LUT sampling, and deterministic CPU skinning and
  particle simulation—producing identical simulation checkpoints and state
  hashes across native desktop, WebGPU, and WebGL2.

## Opt-in AAA Visual Environment Features (Volumetric Fog, Water, Hi-Z SSR & Instanced Grass)

`crates/engine_model/src/environment.rs` extends Kiln's static image-lighting
module (`EnvironmentLighting`, `ReflectionProbe`, `Lightmap`) with four opt-in,
presentation-only visual environment components (plus the aggregate
`VisualEnvironmentConfig` container). Every config uses `#[serde(default)]` with
`enabled: false` and is omitted on serialization at its default so existing
scenes and golden images remain 100% bit-identical:

- **Volumetric Fog & Directional God-Rays (`engine.volumetric_fog@1` / `VolumetricFogConfig`)**
  (`crates/engine_render/src/renderer_volumetric_fog.rs`, `volumetric_fog.wgsl`):
  half-resolution raymarch integrating scene depth, directional shadow maps,
  Henyey-Greenstein forward scattering (`anisotropy` in `-0.95..=0.95`),
  exponential `height_falloff` above `base_height`, IGN jitter, temporal
  reprojection (`temporal_blend` in `0..=0.95`), optional edge-preserving
  `bilateral_blur`, and HDR transmittance compositing (`steps` in `8..=64`,
  `max_distance` in `1..=2000` m). On WebGL2 GLSL ES 300, degrades cleanly to a
  portable analytical height-fog fallback.
- **Procedural Animated Water Surface (`engine.water_surface@1` / `WaterSurfaceConfig`)**
  (`crates/engine_render/src/renderer_water.rs`, `water.wgsl`):
  4-octave Gerstner wave vertex displacement (`wave_amplitude`,
  `wave_frequency`, `wave_speed`, `wave_steepness`, `wind_direction`,
  `subdivisions` in `2..=256`) with analytical normals, Beer-Lambert per-channel
  depth absorption (`shallow_color`, `deep_color`, `absorption`), Schlick
  Fresnel sky/IBL reflections (`fresnel_bias`, `reflection_strength`) blended
  with optional SSR (`ssr_blend`), GGX sun specular glint (`roughness`), and
  animated shoreline contact foam & crest whitecaps (`foam_depth`,
  `foam_intensity`). Runs natively on both WebGPU and WebGL2 GLSL ES 300.
- **Hi-Z Screen-Space Reflections (`engine.ssr@1` / `SsrConfig`)**
  (`crates/engine_render/src/renderer_ssr.rs`, `ssr_compute.wgsl`):
  native/WebGPU compute pass traversing Kiln's SPD Hi-Z depth pyramid
  (`max_distance` in `0.5..=500` m, `max_steps` in `8..=128`, `stride`,
  `thickness` rejection, `max_roughness`, `edge_fade`) with 4-step binary
  refinement and seamless sky/IBL miss fallback (`ibl_fallback_intensity`).
  Degrades with zero GPU cost to analytic/prefiltered IBL reflections on WebGL2.
- **Procedural GPU-Instanced Wind-Animated Grass Scatter (`engine.grass_scatter@1` / `GrassScatterConfig`)**
  (`crates/engine_render/src/renderer_grass.rs`, `grass_scatter.wgsl`):
  generates up to `max_blades` (`1..=262,144`) tapered grass blades inside
  `[bounds_min, bounds_max]` with zero external mesh assets using deterministic
  `wang_hash` scatter (`seed`, `density`, `blade_height`, `blade_width`,
  `height_variation`), smooth distance LOD thinning (`fade_start`..`fade_end`),
  multi-frequency wind waves (`wind_strength`, `wind_speed`, `wind_direction`),
  sun tip translucency (`base_color`, `tip_color`, `translucency`), and
  optional directional shadow reception (`receive_shadows`). Runs natively on
  both WebGPU and WebGL2 GLSL ES 300.
