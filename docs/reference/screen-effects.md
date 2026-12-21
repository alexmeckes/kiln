# Screen color and depth effects

`engine.render_pipeline@1.post.effects` is an ordered array of at most four
immutable material-program bindings. Each pass reads the preceding pass's **linear
scene color** and the view's **original opaque depth**, then writes a separate
color target. The chain runs after geometry, outlines and particles, before bloom,
exposure, tone mapping, FXAA, editor overlays and UI. It runs independently for the
primary camera and each named view. Omission or `[]` preserves the existing path.

## Authoring

Import this exact UTF-8 JSON as a `.material` asset through `assets.import`:

```json
{
  "format": "engine-material-program",
  "version": 1,
  "domain": "post",
  "parameters": { "offset": { "type": "float", "default": 0.02 } },
  "source": "fn post_effect(input: PostInput) -> vec4<f32> { let shifted = screen_color(input.uv + vec2<f32>(param_offset(), 0.)); return mix(input.color, shifted, select(0., 1., input.depth < 0.999)); }"
}
```

Bind its returned SHA-256 through guarded scene `apply` or `transact`:

```json
{
  "post": {
    "effects": [
      { "program": "<returned asset SHA-256>", "parameters": { "offset": 0.04 } }
    ]
  }
}
```

This is the value of `engine.render_pipeline@1`, not a separate component. Preserve
other pipeline fields when editing. Discover that component through `engine discover`
or `engine schema`. `engine material` with `action: "inspect"` validates either
shader domain and reports original scene/catalog guards, parameters and texture
dependencies. Its `prepare` and `preview` actions still target entity surfaces and
reject post-domain assets. Publish post bindings through the ordinary guarded
component operation using the original observation; do not silently refresh guards.

The registry declares `/post/effects/*/program` as a material-program consumer.
Project validation, queries, reimport, export and world loading follow the same
immutable program-to-texture closure as [surface programs](material-programs.md).
Wrong domains, unknown parameters, wrong vector widths, missing programs and
missing declared texture assets reject admission. A post shader cannot be attached
to `engine.surface@1`; omitted `domain` still means `surface`.

## Shader contract

`post_effect(input: PostInput) -> vec4<f32>` receives:

| Field / helper | Meaning |
| --- | --- |
| `input.uv` | View-local coordinates, top-left origin, 0–1. |
| `input.color` | Preceding pass's linear RGBA at this pixel. First pass reads the scene. |
| `input.depth` | Original opaque/cutout depth at this pixel. |
| `input.time_seconds` | Shared fixed-tick presentation clock; pause/save behavior matches surface programs. |
| `screen_color(uv)` | Clamped bilinear read of the preceding color. |
| `screen_depth(uv)` | Clamped nearest read of the original opaque/cutout depth. |
| `param_NAME()` / `sample_NAME(uv)` | The existing typed parameter and declared texture accessors. |

Depth is normalized projection depth, **not world distance**: 0 at the near plane,
1 at the far plane/background. Perspective depth is nonlinear. Packed 24-bit
reads use the same engine-owned path on WebGL, WebGPU and native. Depth covers
opaque/cutout 3D geometry, including its deformation and alpha discard; transparent
surfaces, 2D sprites and UI do not write this depth. Color includes their scene
contributions. Effects change pixels only, not geometry, collision or picking.

Outputs are sanitized to finite nonnegative RGB, capped at 65504, with alpha 1.
HDR targets preserve values above 1; explicit LDR targets clamp at each pass.
There are no authored attachments, resource declarations, writes to input textures,
loops, compute hooks, vertex deformation, temporal history or cross-view feedback.
Existing shader budgets apply, including 32 texture reads per invocation. The
engine-provided color/depth input costs five reads; each additional color helper
costs four and depth helper costs one. Declared textures still count toward the
four texture slots and all programs share the 32-program/512-KiB source pool.

## Lifetime and verification

A nonempty chain allocates exactly two reusable linear color targets and a 16-byte
clock uniform per view. Pass count, order, program or parameter changes do not
allocate targets. Final output always occupies the same target, keeping tone
bindings stable. Sizes, HDR choice and enabling/disabling the chain affect target
identity. Both textures count toward the existing 256-MiB active and 512-MiB staged
budgets, including resize recovery. Bindings/pipelines remain device state;
checkpoints retain only authored order, asset IDs and overrides.

Use [runtime rendering verification](../history/runtime-rendering-verification.md). Its small
fixture checks distortion, depth-dependent tint, noncommutative pass ordering,
four-pass chains, secondary views, unchanged state, exact save redraw, resize,
rejected candidates and stable target-allocation counters on native, WebGPU and
WebGL. The procedural geometry conformance helper compares complete native/Wasm
checkpoints and continuation with one through four authored effects. Pixel hashes
are compared within each backend, not across different GPU implementations.

Recorded screen-effect results: [2026-10-30 acceptance](../evidence/screen-effects-acceptance.json).
