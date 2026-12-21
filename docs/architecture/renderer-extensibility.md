# Renderer extensibility

Rendering accepts sampled presentation data and cannot step or mutate a game.
`engine.render_pipeline@1` configures the authored [scene environment](../reference/materials-lighting.md#scene-environment-and-visual-primitives), post-processing and additional camera views;
`engine.surface@1` binds an immutable material-program asset to a mesh, primitive,
sprite or tilemap. These components are authored and checkpointed like other
components. GPU allocations, compilation outcomes and capability fallbacks are
device state, outside snapshots and saves.

## Views and post-processing

At most one active entity owns `engine.render_pipeline@1`. A minimal declaration
is `{}`. The default `hdr: "auto"` requests linear HDR accumulation; `required`
rejects an unsupported device and `off` explicitly requests the LDR path. Lighting,
emission and transparency accumulate before final exposure and tone mapping.
Sprites, tilemaps and both particle alignments join this linear scene before
bloom, tone mapping and FXAA. Editor gizmos and DOM UI render after these effects.
LDR fallback loses values above its target range before that final pass; inspect
renderer capabilities instead of treating fallback as equivalent HDR output.

```json
{
  "hdr": "auto",
  "post": {
    "exposure": 1,
    "bloom": { "enabled": true, "strength": 0.25, "threshold": 1, "radius": 2 },
    "saturation": 1,
    "contrast": 1,
    "tint": [1, 1, 1],
    "fxaa": true
  },
  "views": [
    {
      "id": "overview",
      "size": [320, 240],
      "camera": {
        "projection": "orthographic",
        "target": [0, 0, 0],
        "yaw": 0.8,
        "pitch": 1.2,
        "distance": 30,
        "ortho_height": 30
      },
      "rect": [0.7, 0.05, 0.25, 0.3],
      "order": 0,
      "opacity": 1
    }
  ]
}
```

Views own named, fixed-resolution offscreen targets. Their cameras sample the
same presented world; they do not create worlds or advance simulation clocks.
Composition rectangles use normalized top-left `[x, y, width, height]` coordinates.
Views compose over the primary view in `(order, id)` order. Camera projections
are `perspective`, `orthographic` or flat XY `2d`. View textures may supply mesh/primitive base-color maps through
[`engine.view_texture@1`](../reference/render-textures.md). All consumers are excluded from
secondary views, so there is no feedback cycle.
Picking defaults to the primary camera. Named-view queries and UI viewport picking are explicit; see [view textures](../reference/render-textures.md).

With the optional `pixel` block ([pixel presentation](pixel-presentation.md); status in
[implementation status](../history/implementation-status.md)) a view carries exactly one of
`rect` and `pixel_rect: [x, y, w, h]`. `pixel_rect` (integer internal pixels, `w` and
`h` equal to the view's `size`, inside `min_internal`) blends the view into the
internal image before the integer upscale; `rect` views draw over the composed
surface as above, blending in linear light at any opacity (a surface that is not sRGB
is configured with its sRGB view format for it). `pixel_rect` without `pixel` is rejected, and pixel mode requires
`post.fxaa: false`. Pixel mode composes straight to the surface and allocates no
full-surface composition target. `pixel` and `resolution` are alternative primary
size policies; authoring rejects a pipeline that specifies both.

`post.tone_mapping` is `aces` (default) or `none`, which is `clamp(color · exposure ·
tint)` with saturation and contrast in their usual order. Without
`"tone_mapping": "none"`, the default ACES curve compresses linear white (`1.0`)
to roughly `232/255` in display sRGB, which visibly dims and shifts painted 2D
art; 2D or palette-sensitive games should explicitly set
`"post": { "tone_mapping": "none" }`. `post.lut` grades the display
image after tone mapping with an `N² × N` texture strip (`size` 16 or 32, `nearest` or
`linear`, optionally crossfaded to `blend_to` by a 4×4 Bayer `dither` or a `mix`);
both strips are declared `texture` references and the renderer rejects a strip that is
not loaded or not exactly `size² × size` pixels. With `hdr: off` in pixel mode and
`tone_mapping: none` the scene accumulates in `Rgba8UnormSrgb`, so an unlit sRGB colour
round-trips byte for byte; `capabilities_json().tone` reports `accumulation` and
`palette_exact`. That scene format has no pipelines for authored material programs,
GPU particles, custom post effects or weighted transparency, which are refused at
admission with the reason. Use HDR auto or ACES when those paths are required.

`engine.render_pipeline@1` is an ordinary runtime-writable component: mutating
`RenderPipeline.post` through `world.get_mut::<RenderPipeline>` is re-read by
the renderer every frame at the cost of one dirty component write per tick.
`exposure`, `saturation`, `contrast`, `tint`, `bloom`, `fxaa`, `tone_mapping`
and `lut` blend weights are all safe to animate at runtime (for example, dimming
and desaturating the world while a modal is open and restoring them on close);
switching `post.lut.texture` or `post.lut.blend_to` requires the referenced
strip texture asset to already be admitted.

There are at most four additional views, each 16–2,048 pixels per dimension,
with at most 4,194,304 additional pixels in total. Device allocation limits and
the 256 MiB active target budget apply as well. Retained targets, pending candidates
and resize staging share a 512 MiB budget. Accounting includes scene color/depth,
tone mapping, FXAA, the half-resolution bloom pair and linear composition targets.
`capabilities_json()` reports the selected path, pass counts and renderer resource
accounting. Tracked texture bytes describe allocations, not measured driver
residency. Secondary views redraw geometry and shadows; their CPU/GPU cost grows
with scene complexity as well as pixel count.

Custom [screen effects](../reference/screen-effects.md) add up to four ordered `post.effects`
passes. Their `domain: "post"` programs read preceding linear color and original
opaque depth. Two reusable targets per view are included in the same budgets;
tone mapping and UI follow the chain.

## Primary world resolution

The optional `resolution` field separates the primary world target from the
full-size UI surface. It supports proportional scaling, fixed dimensions,
nearest/linear composition and contain/integer letterboxing. Picking and
projection share the resolved viewport; see [sizing, input and verification](../reference/render-resolution.md).

## Portable material programs

A `.material` asset is exact UTF-8 JSON, content-addressed by SHA256. For example:

```json
{
  "format": "engine-material-program",
  "version": 1,
  "label": "Tint and emission",
  "parameters": {
    "tint": { "type": "vec3", "default": [0.2, 0.8, 0.4] },
    "glow": { "type": "float", "default": 0 }
  },
  "textures": {},
  "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { var output = material_default(input); output.base_color = vec4<f32>(input.base_color.rgb * param_tint(), input.base_color.a); output.emission = param_tint() * param_glow(); return output; }"
}
```

The component selects that immutable asset and supplies optional typed overrides:

```json
{
  "program": "<SHA256 of the exact material JSON bytes>",
  "parameters": { "tint": [0.8, 0.2, 0.4], "glow": 2 }
}
```

`engine.material@1` still describes the underlying PBR material and alpha mode.
The surface program modifies fragment values before the selected PBR/unlit equation. An optional bounded
[vertex hook](../reference/vertex-programs.md) deforms static mesh presentation with explicit
conservative bounds. Programs cannot change animation, collision or picking. Picking remains geometric even when an
effect makes pixels transparent. Material output alpha participates in the
underlying mask/blend policy; an opaque material remains opaque.

Parameters are named `float`, `vec2`, `vec3` or `vec4` values. Generated
`param_NAME()` accessors preserve declared types. Texture declarations have
`{ "asset": "<texture SHA256>", "role": "color" }` or `role: "data"`;
`sample_NAME(uv)` reads the declared texture with its correct color interpretation.
The fragment input exposes `base_color`, `emission`, `normal`, `uv`,
`world_position` and `time_seconds`; output exposes the first four values.
`material_default(input)` preserves the input values. Browser drawing supplies
fixed-tick seconds, wrapping every 1,000,000 seconds; frame rate and wall-clock
time do not advance this shader clock.
Named bindings use deterministic lexical order. Missing dependencies or overrides
with unknown names/wrong vector lengths reject admission.

Programs are deliberately bounded: 64 KiB JSON, 16 KiB WGSL, 16 parameters,
four textures and 16 authored functions. The compiler also bounds intermediate
expressions, expanded call cost and texture samples. Loops, recursion, resource
declarations, custom entry points and arbitrary shader
attributes are unavailable. Vertex hooks use the same bounded source contract. The shared compiler validates WGSL and translation
to GLSL ES 3.00 before device-specific pipeline creation. Compiler diagnostics
include a code, JSON path and source line/column where available.
The renderer admits at most 32 programs and 512 KiB of combined program source,
including pending imports. Concurrent imports of the same immutable program share
one compilation and allocation reservation.

## Agent workflow

The [material authoring reference](../reference/material-programs.md) gives complete request and
publication semantics. Discover `engine.surface@1`, `engine.render_pipeline@1` and the `material`
operation through the selected application's schema. The same Project operation
is available through CLI, HTTP and MCP:

```sh
engine material --project ROOT --request request.json
```

Connected Studio imports `.material` files through the same asset store. Selecting
a material asset prepares a surface binding with its default parameters, then
publishes the returned operations with the original scene guards. The component
inspector exposes subsequent parameter edits.

`inspect` accepts a scene plus either an existing asset or unpublished exact JSON:

```json
{
  "action": "inspect",
  "scene": "scenes/main.scene.json",
  "source": { "kind": "inline", "source": "<exact material JSON text>" }
}
```

`prepare` and `preview` additionally require `entity_id`, `parameters`,
`document_revision` and `validation_catalog` from the original observation.
They return the candidate component, exact scene operations, asset import bytes
and texture dependencies. Preparation does not write an asset or scene, start a
game, rebuild the application or claim GPU success. Preview supplies an isolated
renderer descriptor. Import its exact material bytes through `assets.import`,
then publish the returned operations with the original guards using `apply` or
`transact`. A conflict requires a fresh observation and reconsideration.

Asset admission and export follow the explicit material-to-texture dependency
closure, including dormant declared world members. Reimport replaces the entire
immutable program reference; a texture embedded in a program is not a mutable
scene field. Import new texture bytes, create a new program referencing them,
then publish the new program binding.

Browser hosts load programs before asking for missing textures, then prepare the
scene's target configuration before its first draw. The public renderer exposes
`import_material_program`, `configure_render_pipeline`,
`prepare_scene_render_pipeline` and `missing_material_programs`. Compilation and
allocation candidates commit only after their device validation succeeds. A
failed replacement retains the prior working program/configuration. Promise
completion does not hold a mutable Wasm renderer borrow across browser frames.

## Verification

Use freshly matching native and Wasm builds. Relevant checks are the shared
`material_program` tests, model pipeline tests, core `render_extensions`, CLI
`material` tests, renderer shader tests, strict Wasm Clippy and the host admission
harness `scripts/check-render-program-host.mjs`.

Serve the isolated fixtures with `scripts/serve-render-capabilities.py --port PORT`
on a task-owned unused port, then open `/render-extensibility.html?backend=webgpu`
and `?backend=webgl` with the supported browser tool. The suite compares real
pixel counterfactuals, failed-shader retention and complete unchanged simulation
states. Screenshots still require visual inspection; CPU compiler success is not
GPU evidence, and a rendered fixture is not a performance measurement.
The [acceptance record](../evidence/renderer-extensibility-acceptance.json) identifies the
verified artifacts, commands, browser observations and remaining device limits.

## Speculative world preparation

`prepare_render_pipeline_hint` stages a validated authored configuration without
selecting it as the manual or active configuration. The normal active/manual/
one-candidate target cache and 512 MiB staging limit apply. `render_pipeline_hint_ready`
checks against the current viewport; `discard_render_pipeline_hints` revokes pending
work and keeps the active/manual target sets. No renderer borrow spans the GPU
error-scope await. `has_render_asset(kind, hash)` is a read-only cache observation.

Studio and the player use these APIs through the bounded world render stager.
It yields between assets and preserves active + warm resource references. Runtime
startup and final lighting, material, font and scene validation remain in ordinary
candidate admission. See [world preloading](worlds.md#background-render-asset-preloading).

[Area lighting and weighted transparency](../reference/area-transparency.md) adds rectangular emitters and the optional `transparency: "weighted"` pipeline mode, with explicit float-blend admission and per-view budgets.

## Stylized colors and bloom

[Unlit materials and tone selection](../reference/unlit-materials.md) provide independent
`material.shading: "unlit"` and `post.tone_mapping: "none"` controls. The default
remains PBR plus ACES. Unlit bypasses 3D lighting; fog, alpha and post-processing
remain explicit. Tone bypass preserves the existing HDR/LDR formats and their
precision limits.

Surface programs run before lighting, fog and final tone mapping. Writing a base
color alone does not bypass those later stages; choose the explicit shading and
tone options when those bypasses are intended. For an emission-driven palette, set the
underlying material's PBR contribution deliberately and return linear emission;
verify the result under the selected render pipeline. An inverse tone-map trick
is not a general unlit mode: exposure, fog, bloom and output clipping still apply.

Bloom extracts `max(linear_scene_rgb - threshold, 0)` before exposure and the
selected tone mapping (ACES by default).
Its threshold is in pre-exposure scene units, not displayed brightness. Lowering
exposure does not stop an HDR surface from contributing bloom. To debug colored
halos, disable bloom first, inspect the linear emission/base values, then tune
threshold/strength and exposure together. These semantics are shared by WebGL
and WebGPU; the program cannot change picking, geometry or simulation.

[Runtime diagnostic geometry](../reference/debug-draw.md) adds explicit persistent typed lines
and circles. [Native offscreen capture](../guides/native-offscreen.md) uses the same renderer
without a window/surface and returns bounded RGBA/PNG evidence.
