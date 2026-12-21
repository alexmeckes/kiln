# Pixel presentation for 3D scenes (design)

Status: **frozen v1, signed off by the developer on 2026-10-27 (U-04)**. Design drafted 2026-10-26, frozen 2026-10-26. Explicit instance sets and analytic
bursts are implemented; see [their executable contract](../reference/instance-rendering.md).
The `render_pipeline.pixel` block, the toon schema and the outline passes below are implemented
on `engine.material@1` and `render_pipeline.pixel.outlines` (see below).
Stability is implemented: `engine.pixel_snap@1`, `engine.dither_fade@1` and
`render_pipeline.environment.shadow` with lazily allocated shadow maps (see
[Stability](#stability)).
[Material silhouettes](../reference/material-outlines.md) implement the bounded color/width contract and
the folded remainder of the outline design: the `DstColor x strength` silhouette, the crease
pass and the `pixel.outlines` parameters.
[Material toon ramps](../reference/toon-materials.md) implement a smaller independent contract
on `engine.material@1`. The rest of the frozen `engine.toon_shading@1` schema (part rows,
`row_index`, glint, dither) is folded into `engine.material@1.toon` and implemented there;
its `outline` is folded into `engine.material@1.outline` (register amendment below).
[Independent world resolution](../reference/render-resolution.md),
[compensated orthographic scrolling](../reference/render-resolution.md#compensated-scrolling-and-overscan),
and [unlit materials with ACES bypass](../reference/unlit-materials.md) are implemented as
smaller primitives; they do not implement that complete block or palette-exact LDR.
[Implementation status](../history/implementation-status.md) stays authoritative. Companion designs: [mobile hosts](mobile-hosts.md) (UI raster,
pacing, quality tiers) and [device lab](device-lab.md) (measurement and budgets).
A change to a frozen schema, bound or state class needs a new review and sign-off.

Motivating example: a portrait game renders a 3D scene with an orthographic
camera into a 270×480 internal image, upscales it ×4 with nearest filtering to a
1080×1920 phone, shades with fixed four-colour ramps and one-pixel outlines, and
shows a pile of about 1,300 coins plus coins flying in on every tap. Small actors
are pixel sprites drawn 1:1 inside the 3D world.

## What exists and what blocks the look

Historical design baseline from `crates/engine_render` at commit `4ff6666`.
Subsequent work added allocation-only target keys, persistent post uniforms,
[GPU recovery](device-recovery.md), [world resolution](../reference/render-resolution.md) and
[unlit/tone selection](../reference/unlit-materials.md);
the bullets below describe the original motivation, not current API status.

- Primary view targets are allocated at surface size (`renderer_post.rs::prepare`). Tone and compose passes reconstruct with an explicit 4-tap bilinear filter (`post.wgsl::sample_image`). Composition draws every view into a full-surface `Rgba8UnormSrgb` composition target, then a display-encoding pass writes the surface (`Passes::compose`). For a 1179×2556 phone the HDR target set, composition target included, is about 96 MB by `validate_allocation`'s own count.
- ACES tone mapping is always applied (`tone_fragment`). With `hdr: off` the scene accumulates linear values in `Rgba8Unorm`, so dark palette colours cannot round-trip exactly.
- The render-target cache key is the whole `RenderPipeline` JSON plus size (`renderer_post.rs::key`), so animating any pipeline field (a camera, exposure, tint) reallocates every target and the mobile host blocks on preparation. Every post pass also creates a fresh uniform buffer and bind group each frame (`Passes::binding`).
- The surface-program hook runs before a fixed PBR, image-lighting and 16-light path (`renderer_lighting.rs::MAX_LIGHTS`); program output cannot bypass lighting or tone mapping ([renderer extensibility](renderer-extensibility.md)).
- The directional shadow box refits to all entity bounds every frame. The directional map and the local-light shadow atlas are both 2048² `Depth32Float`, 32 MiB together, allocated when the renderer is created.
- A lost device or surface is a sticky fault string ("reload the renderer"), not a recoverable status.
- Reusable today: orthographic cameras and fixed-size secondary views (at most 4 views, 4,194,304 pixels), automatic instancing (up to 50,000 instances), the Bayer LOD dither, a packed-depth opaque prepass that already redraws opaque geometry WebGL2-safely, GPU skinning (64 joints, 4 weights), nearest-filtered sprites, native offscreen capture with exact PNG readback ([native offscreen](../guides/native-offscreen.md)), and the saved-source pattern of [GPU particles](../reference/gpu-particles.md).

## Contract conventions

Every schema in this design states five things, collected in the [schema register](#schema-register):

- **Bounds.** Every number has a range, every list a maximum and every enum its values. Unknown fields are rejected (`deny_unknown_fields`, as `RenderPipeline` already does). Authored numbers pass `validate_authored_numbers` before narrowing to f32.
- **Save and parity class.** One of: **A** authored or simulation data (in checkpoints, exact native/Wasm comparison); **S** content-addressed asset (immutable, validated at import, referenced by sha256); **D** device or presentation state (never saved, never compared, reconstructible from A and S after device loss or suspension); **E** evidence (files the simulation never reads).
- **Owner crate.** Schemas of authored render components live in `engine_model` (as `engine.render_pipeline@1` and `engine.sprite@1` do today); the renderer in `engine_render` only reads them. New presentation fields reach the renderer through one optional field on `engine_core::RenderEntity` and one line in `EngineWorld::presentation` (`crates/engine_core/src/lib.rs`); edits there are serialized, one at a time.
- **Asset and entity references**, declared so validation and export see them even while dormant.
- **Verification route**, from the standard routes: unit tests in the owner crate; the **component route** (`cargo test -p engine_core --test render_extensions`, `node scripts/check-conformance.mjs` with native and Wasm rebuilt together, declared references); the **renderer route** (Wasm Clippy for `engine_render`, WGSL validation and GLSL ES 3.00 translation in `cargo test -p engine_render`, existing native offscreen goldens unchanged, the pixel goldens below on Metal, WebGPU and WebGL2); the **device route** (device-lab soaks against its budgets).

Pixels are never a parity contract: native and Wasm compare simulation state, not images.

## One pixel frame

```text
fixed 60 Hz ticks (unchanged) -> presentation (RenderEntity[])
renderer.draw():
  fit(surface W×H) -> k, internal (w,h) + overscan m, origin            [device state]
  snap orthographic camera in the view plane -> residual r              [device state]
  shadow pass: authored bounds, texel-snapped, map_size                 [atlas]
  prepass (opaque/cutout): packed depth | edge (normal, strength, id)   [internal]
  lit opaque pass: entry points pbr | toon | unlit; instance sets; bursts
  outline passes: silhouette (DstColor × factor), crease (additive)
  OIT (optional) -> transparent, XY sprites, particles
  tone (none|aces|agx|reinhard) -> LUT (nearest, optional dither crossfade) [internal display, Rgba8UnormSrgb]
  pixel views composited at pixel_rect inside the internal image
compose: nearest ×k, crop or letterbox (backdrop), + residual offset -> surface
         (pixel mode writes the surface directly: no full-surface composition target)
UI overlay (device resolution or integer divisor; cached; nearest) -> surface
present (frame pacer decides which vsyncs render)
```

New code goes into new modules (`renderer_pixel.rs`, `renderer_toon.rs`, `renderer_outline.rs` with `outline.wgsl`, `renderer_instance_sets.rs`, `renderer_bursts.rs`) so the large `renderer.rs` only gains hook points. The first package also splits today's `post.wgsl` and `renderer_post.rs` into separate compose and tone modules, so the nearest compose and the tone/LUT work land in different files. Every feature below is opt-in; with pixel mode off, default behaviour and existing golden hashes are unchanged.

## Allocation key and live configuration

The render-target `AllocationKey` contains only allocation fields: surface size, internal size including overscan, hdr, transparency mode, outline-target presence, shadow map size, and each view's id and size. Cameras, rects, opacity, order, exposure, tint, tone, LUT references, snap flags and outline thresholds are read live each frame. Post uniform buffers persist and are updated with `queue.write_buffer`; bind groups are rebuilt only when a bound texture changes. A prewarm call compiles the toon, outline and compose pipelines behind a splash screen. Capabilities report `target_allocations` and `pipeline_prepares` counters, so a test can prove that editing a camera or exposure allocates nothing.

Budget: in pixel mode at 1179×2556 the view targets total under 8 MiB (295×639 internal plus a one-texel overscan). The two shadow textures are counted separately, `map_size² × 4` bytes each. The existing 256 MiB `MAX_TARGET_BYTES` cap still applies.

## Device loss

Device loss (the wgpu device-lost callback or `CurrentSurfaceTexture::Lost`) becomes a recoverable status, `RenderStatus::Lost { reason }`, instead of a fault string. The renderer stops drawing and holds no state that cannot be rebuilt: the host drops it and creates a new one from the same presentation inputs (render pipeline, admitted assets, quality profile). Nothing in the simulation changes, and ticks are unaffected. How many losses a host tolerates before it falls back or shows a fatal screen is host policy ([mobile hosts](mobile-hosts.md#lifecycle); the web host's own rule). Validation errors stay faults.

The shipping browser player and Studio retain the same runtime while reconstructing
an isolated renderer, admitting its assets and render pipeline before publication.
WebGL context loss calls `preventDefault`, releases held device capture and waits
for `webglcontextrestored` before reconstruction. Restoration is sticky even if both
events arrive between frames. Browser recovery permits three losses per launch and
15 seconds per admission, then reports a host fault. A late candidate is disposed.
The native desktop player likewise permits three reconstructions per launch and
replays retained GPU content without replacing its runtime, input, audio or saves.
Recovery elapsed time is excluded from the host accumulator; no synthetic ticks
or gameplay callbacks are run. Mobile policy is unchanged.

`node scripts/check-renderer-recovery.mjs` tests host cancellation, events and
publication ordering. The native acceptance script injects `device_loss` with a
held key and checks its existing replay/save assertions after reconstruction.
These host tests do not replace real backend acceptance.

## Pixel mode (`engine.render_pipeline@1`)

```json
{
  "hdr": "off",
  "post": { "tone_mapping": "none", "exposure": 1, "fxaa": false },
  "pixel": {
    "pixel_world_size": 0.0260417,
    "min_internal": [240, 480],
    "max_internal": [420, 760],
    "fallback": "letterbox",
    "backdrop": [0.055, 0.043, 0.086],
    "overscan": 1,
    "snap_camera": true,
    "subpixel_compensation": true,
    "outlines": { "enabled": true, "depth_threshold": 0.6, "depth_slope": 0.0067, "normal_threshold": 0.6, "kernel": "cross" }
  },
  "views": [ { "id": "mirror", "size": [96, 96], "pixel_rect": [8, 8, 96, 96], "camera": { "projection": "orthographic" } } ]
}
```

Bounds of the `pixel` block (absent means pixel mode off):

| Field | Bound | Default |
| --- | --- | --- |
| `pixel_world_size` | 1e-4 to 100 m per internal pixel | required |
| `min_internal`, `max_internal` | integer sides 64 to 1024; `max ≥ min` per axis | required |
| `fallback` | `letterbox` or `sharp_bilinear` | `letterbox` |
| `backdrop` | sRGB float3, each 0 to 1 | `[0, 0, 0]` |
| `overscan` | integer 0 to 4 internal pixels | 1 |
| `snap_camera` | bool | true |
| `subpixel_compensation` | bool; true requires `snap_camera` and `overscan ≥ 1` | true |
| `outlines.enabled` | bool | false |
| `outlines.depth_threshold` | 0 to 100 m | 0.6 |
| `outlines.depth_slope` | 0 to 1 | 0.0067 |
| `outlines.normal_threshold` | 0 to 2 (on `1 − dot(n_p, n_q)`) | 0.6 |
| `outlines.kernel` | `cross` (4 neighbours) or `square` (8) | `cross` |

Pixel mode requires `post.fxaa: false`. Bloom keeps its existing rule (it needs `hdr` auto or required), runs at internal resolution and is never palette-exact.

### Integer fit

`k` is the largest integer ≥ 1 for which `ceil(W/k) ≥ min_w` and `ceil(H/k) ≥ min_h`. The internal size is `(min(ceil(W/k), max_w), min(ceil(H/k), max_h))` and the origin is `floor((W − w·k)/2)` per axis.

- A negative origin crops less than half an internal pixel per edge (the `ceil` rounding).
- A positive origin appears only where `max_internal` clamps. `fallback: letterbox` fills the bars with `backdrop` at integer scale, so every k×k block stays uniform. `fallback: sharp_bilinear` instead scales the internal image by `min(W/w, H/h)` with sharp-bilinear filtering (nearest inside texels, a one-pixel bilinear seam); blocks are then no longer uniform, which suits desktop windows, not phones.
- If even `k = 1` fails (a surface smaller than `min_internal`, such as a small desktop window or an editor pane), the internal size is `min_internal`, shown scaled down with sharp-bilinear filtering and letterboxed with `backdrop`, whatever `fallback` says.
- The receipt reports `k`, the internal size, the origin, the overscan and `fit: integer | clamped | below_minimum`.

| Screen | k | Internal |
| --- | --- | --- |
| 1080×1920 (reference) | 4 | 270×480 |
| 1170×2532 | 4 | 293×633 |
| 1179×2556 | 4 | 295×639 |
| 1320×2868 | 5 | 264×574 |
| 750×1334 | 2 | 375×667 |
| 828×1792 | 3 | 276×598 |
| 1080×2400 | 4 | 270×600 |
| 720×1600 | 3 | 240×534 |
| 1440×3200 | 6 | 240×534 |
| 1620×2160 | 4 | 405×540 |
| 2064×2752 | 5 | 413×551 |
| 1920×1080 (landscape window, clamped) | 2 | 420×540, 540-pixel bars left and right |

These rows use the example block above. Internal images range from about 130k to 250k pixels, so fragment cost is small on every tier. Because `pixel_world_size` is constant, pixel sprites stay 1:1 and taller or wider devices see more world; games keep gameplay inside the minimum core and dress the set out to the maximum.

### Snapped camera and sub-pixel compensation

In pixel mode an orthographic primary camera is resized to the overscanned target: its projection spans `(w + 2m) × (h + 2m)` internal pixels of `pixel_world_size`, and the receipt reports the visible `ortho_height = h · pixel_world_size`. Perspective cameras render low-resolution with nearest filtering but are not snapped (receipt `snap: unsupported_perspective`).

Snap math runs in f64 on the CPU. With camera right and up vectors `R`, `U` (fixed by yaw and pitch), target `t` and `s = pixel_world_size`: `a = dot(t,R)/s`, `b = dot(t,U)/s`, `t' = t + (round(a)−a)·s·R + (round(b)−b)·s·U`, residual `r = (a − round(a), b − round(b))` with components in [−0.5, 0.5]. The eye moves with `t'`.

Compose samples internal texel `floor((p − origin)/k + m + (r.x, −r.y))` for surface pixel `p`, so the image moves in single physical-pixel steps while the internal grid never moves. Internal targets are `(w + 2m) × (h + 2m)`. With `subpixel_compensation: false` the residual is dropped and the image moves in whole internal pixels.

### Viewport mapping

One `ViewportMapping` (device state, owned by `engine_render`) is the single source of truth for screen-to-world conversion. `pick`, `pointer_ray`, `ground_point`, `project_world_points`, `screen_to_world_2d` and entity-bounds projection keep accepting normalized surface coordinates and convert through it (identity when pixel mode is off). `viewport_mapping_json()` serves native world taps and world-anchored UI ([mobile hosts](mobile-hosts.md#touch-world-taps-and-ui)).

### Pixel views

A view with `pixel_rect: [x, y, w, h]` (integers, internal pixels from the top-left of the visible internal image) is composited into the internal image before upscaling, so it inherits the integer scale. Bounds: `w, h` equal the view's `size`; `x + w ≤ min_w` and `y + h ≤ min_h`, so the view is visible on every device; `pixel_rect` and `rect` are mutually exclusive; `pixel_rect` requires the `pixel` block. Views with `rect` keep today's behaviour and filter and are drawn over the composed surface. The existing limits (4 views, 4,194,304 pixels) are unchanged.

## Tone, palette exactness and LUTs

- `post.tone_mapping`: `aces` (default, unchanged), `agx` (canonical AgX highlight-preserving cinema curve), `reinhard` (`c / (1 + c)`), or `none`, which is `clamp(color · exposure · tint)` with saturation and contrast still applied in today's order. Only `none` qualifies for `palette_exact: true`.
- With `hdr: off` in pixel mode the scene accumulation target becomes `Rgba8UnormSrgb`: it stores encoded values and blends in linear, so an unlit sRGB palette colour round-trips byte-exact. The RGBA16F path is also exact after encoding.
- Output is **palette-exact** only with `tone_mapping: none`, exposure, saturation, contrast and tint at 1, bloom off and no LUT or a `nearest` LUT that maps palette colours to palette colours. The receipt reports `palette_exact: true | false`.
- `post.lut`: `{"texture": "<png sha256>", "size": 16, "filter": "nearest", "blend_to": "<png sha256>", "blend": 0.0, "blend_mode": "dither"}`. An N²×N strip applied in display space on the internal image. Bounds: `size` 16 or 32, and both textures must be exactly `size² × size` pixels; `filter` `nearest` or `linear`; `blend_to` optional; `blend` 0 to 1; `blend_mode` `dither` or `mix`. `dither` crossfades through a 4×4 Bayer pattern on the internal grid (blend quantized to 1/16), so every pixel lands on LUT A or LUT B and the palette is preserved (day/night, seasons, time-lapse grading). `mix` interpolates and is not palette-exact. LUT textures are ordinary admitted texture assets and export dependencies.

## Toon and unlit shading (`engine.toon_shading@1`)

```json
{
  "mode": "toon",
  "palette": "<sha256 of ramp atlas PNG>",
  "row": 0,
  "parts": { "body": 1, "trim": 2, "accent": 3 },
  "row_offset": 0,
  "thresholds": [0.0, 0.10, 0.34, 0.72],
  "texture_mode": "none",
  "light_scale": 0.2546,
  "ambient_scale": 1.0,
  "glint": { "threshold": 0.75, "color": "#fffbe6", "shininess": 87 },
  "dither": 0.0,
  "outline": { "silhouette": 0.42, "crease": 0.0, "ids": "entity" }
}
```

Bounds:

| Field | Bound | Default |
| --- | --- | --- |
| `mode` | `toon` or `unlit` | `toon` |
| `palette` | optional texture sha256: a ramp atlas PNG, sRGB, width 2 to 8 (one column per band), height 1 to 256 (one row per ramp) | absent |
| `bands` | 2 to 8 `#rrggbb` colours; used when `palette` is absent; exactly one of the two is required | — |
| `thresholds` | one per band, `thresholds[0] = 0`, strictly increasing, each in [0, 64] | required |
| `row` | 0 to 255 | 0 |
| `parts` | at most 16 entries; GLB material name (1 to 64 bytes) → row 0 to 255 | `{}` |
| `row_offset` | 0 to 255 | 0 |
| `texture_mode` | `none`, `row_index` or `multiply` | `none` |
| `light_scale`, `ambient_scale` | 0 to 16 | 0.8/π ≈ 0.2546, 1.0 |
| `glint` | optional; `threshold` (0, 64], `color` `#rrggbb`, `shininess` 1 to 1024 | absent |
| `dither` | 0 to 1 (fraction of each band boundary dithered on the internal grid) | 0 |
| `outline.silhouette` | 0 to 1 (edge colour multiplier; 1 draws no silhouette) | 0.42 |
| `outline.crease` | 0 to 1 (additive) | 0 |
| `outline.ids` | `entity`, `instance` or `none` | `entity` |

- Colours come from the ramp atlas (sampled with `textureLoad`, nearest) or inline `bands`. The row is the part's row (or `row`) plus `row_offset` plus any per-instance `palette_row`. A row beyond the atlas height clamps to the last row and the receipt counts `row_clamped`.
- `parts` maps GLB material names to atlas rows, which requires `engine_assets` to keep material names per primitive (≤ 64 bytes).
- `row_offset` swaps palettes for cosmetics or seasons through a per-instance lane, so batches do not split.
- `texture_mode`: `none`; `row_index` (the base-colour texture's R channel selects the ramp row per texel, keeping pixel textures and face sheets palette-exact; the texture must be nearest-filtered without mipmaps); `multiply` (not palette-exact).
- Intensity: `I = light_scale · [lum(sun)·max(N·L,0)·shadow + Σ lum(c_i)·att_i·max(N·L_i,0)·localShadow_i] + ambient_scale·lum(ambient)·(0.55 + 0.45·max(n.y,0))`. The band is the largest `j` with `I ≥ thresholds[j]`; the colour is `atlas[row][band]`. A Blinn glint `light_scale · lum(sun) · max(N·H,0)^shininess · shadow` at or above its threshold wins. Emission is added after the ramp. Fog applies only when `fog_density > 0`. The default `light_scale = 0.8/π` lets DCC sun strengths port directly.
- `unlit` skips lighting: the colour is the entity's base colour or base-colour texel (`texture_mode` `none` or `multiply`), or the top band of the selected row (`row_index`). Emission and fog apply as above.
- New fragment entry points `_engine_fragment_toon` and `_engine_fragment_unlit` share the existing vertex stage and are selected per batch through the material key, avoiding register pressure from the PBR uber path.
- Picking, collision and simulation are unchanged. Pixels near band thresholds may differ across GPUs; pixels are not a parity contract.

## One-pixel outlines

- With outlines enabled, the packed-depth prepass gains a second `Rgba8Unorm` target: an octahedral view normal (RG), the silhouette strength class (B) and an 8-bit id hash per entity or per instance (A). Two neighbours whose ids hash alike (1 in 256) draw no silhouette between them; that is accepted. Multiple render targets are the default: WebGL2 guarantees at least four draw buffers and no depth-texture sampling is needed. The renderer falls back to two single-target prepasses only if the multiple-target pipeline fails validation on an adapter, and reports `outline_prepass: mrt | two_pass` in capabilities.
- A full-screen silhouette pass at internal resolution with the configured kernel marks pixel `p` as an edge when some neighbour `n` has `viewDepth(n) − viewDepth(p) > depth_threshold + depth_slope·viewDepth(p)` and a different id. It outputs `strength(p)` with a `DstColor × Src` blend and never reads scene colour.
- An optional additive crease pass marks `1 − dot(n_p, n_q) > normal_threshold` with a convexity test.
- **As implemented** (register amendment approved 2026-11-02, [material outlines](../reference/material-outlines.md#strength-crease-and-pixel-parameters)): the silhouette is main's outward dilation, so the roles are mirrored: the nearer source pixel `n` paints the farther destination `p` when `viewDepth(p) − viewDepth(n) > depth_threshold + depth_slope·viewDepth(n)`, with the id compared exactly (no 8-bit hash), and the strength is the owner's, applied to the pixels beside the edge. The prepass normal is the facing world normal (octahedral RG; dot products do not depend on the space), the id stays the exact 32-bit identity target, and the strength class is read from the style table by owner. The crease marks convex edges between pixels of one identity, on both sides, and needs `pixel.outlines.enabled`. The multiple-render-target path is the only one built (`outline_prepass: "mrt"`).
- Order: after the lit opaque pass, before OIT, transparency and XY sprites. Instances can outline individually; sprites (baked outlines), particles and transparent surfaces do not.

## Stability

- **`engine.pixel_snap@1`** `{"group": "<uuid>|null"}`: at draw time the snapped entity's world translation, or with `group` the group root's, snaps to the view-plane grid, and the same delta applies to every member. Picking uses snapped geometry; simulation transforms are untouched. It applies only to orthographic primary views in pixel mode and is ignored otherwise.
- **Stable shadows** `render_pipeline.environment.shadow`: `{"bounds": {"center": [0,0,0], "radius": 9}, "map_size": 1024, "snap": true}`. A fixed light-space box with translation snapped to shadow texels. Bounds: `center` finite within ±10,000 m; `radius` 0.1 to 1,000 m; `map_size` 512, 1024 or 2048 (part of the allocation key; it sizes the directional map, and the local-light atlas keeps its size unless the quality profile turns local shadows off); `snap` bool, default true. Without the block, today's refit applies.
- **`engine.dither_fade@1`** `{"fade": -1..1}` drives the existing LOD Bayer lane in every pass (dissolves, props rising or fading). Coverage is `1 − |fade|`, quantized to 1/16 by the 4×4 pattern; a negative `fade` uses the complementary pattern, so an entity at `f` and another at `−(1 − f)` cover each pixel exactly once in a crossfade. Combining it with `engine.mesh_lod@1` on one entity is rejected.

## Pixel sprites in 3D

`engine.sprite@1` gains five fields:

- `orientation`: `xy` (default, today's behaviour) or `camera_plane`: the quad lies in the plane spanned by the primary camera's right and up vectors through the entity's world translation. The entity's rotation is ignored; its scale still multiplies the quad. A blend camera-plane sprite keeps the sprite painter order (layer, world Z, entity UUID).
- `pixel_scale`: bool, default false; world size = frame pixels × `pixel_world_size`, where the frame is `round(|uv_rect extent| · texture size)` in each axis. It needs `filter: "nearest"`. With pixel mode off the sprite draws at its authored `size` and the `pixel_sprites` receipt reports `pixel_scale: inactive`.
- `depth`: `quad` (default) or `pivot`, which gives every fragment the clip-space depth of the entity's pivot (its world translation), so a sprite is wholly in front of or behind a prop instead of clipping partially into it. Without a tilt a camera-plane quad already has one depth; `pivot` matters for a tilted quad.
- `alpha`: `blend` (default, the sorted transparent path) or `cutout` (threshold 0.5), plus `outline_ids` (bool, default true) so a cutout sprite can opt out of the outline id buffer.

Cutout sprites draw in the opaque pass with depth write, after the meshes, and join PX-9's id prepass as one more opaque batch. A cutout sprite is an outline owner when its entity also carries `engine.material@1.outline` and `outline_ids` is true: its alpha silhouette gets the one-pixel outline of that style, and the alpha holes outline like edges. The prepass shades only the atlas sample: it ignores an authored surface program's alpha, and the soft-particle depth pass omits cutout sprites (it includes them only through the outline prepass).

In orthographic pixel mode the quad's min corner (`pivot − anchor · size`, on the view plane) snaps to the internal grid with `snap_delta` and the whole quad moves with it. Snapping the corner, not the pivot, keeps odd frames (15×23) on whole texels, so a 16×24 frame covers exactly 16×24 internal pixels at any residual and its texels sit on pixel centres rather than ties. Pixel sprites apply to the primary view only (named views and the editor draw the authored rectangle). Fixed-tick sprite clips, rectangle picking and the `engine sprites` preparation operation (extended with `pixel_scale`, which leaves `size` as authored) keep their contracts ([sprites](../reference/sprites.md)); picking and `entity_bounds_json` use the drawn (resized, camera-plane, snapped) rectangle. `camera_plane` cannot be a 2D light receiver. `capabilities_json()["pixel_sprites"]` reports `sprites`, `camera_plane`, `cutout`, `pivot`, `pixel_scale` (`active` or `inactive`) and `snapped`.

## Instance sets (`engine.instance_set@1`)

- **Asset** `.instances` version 1 (new asset kind `instance_table` in `engine_model`; the codec lives there so native and Wasm share it, the import operation in `engine_cli`). Little-endian. A 40-byte header: magic `EINS`, version u32 = 1, count u32 (1 to 65,536), reserved u32 = 0, conservative position bounds min f32×3 and max f32×3. Then `count` 40-byte records: position f32×3, rotation quaternion f32×4 (x, y, z, w), uniform scale f32, `palette_row` u16, `reveal_key` u16, reserved u32 = 0. Import rejects a wrong magic or version, nonzero reserved fields, non-finite values, positions outside ±10,000 m or outside the header bounds, quaternions whose norm is more than 1e-4 from 1, scales outside (0, 1,000], and tables over 4 MiB.
- **Component:** `{"mesh": "<glb>", "mesh_node": 0, "table": "<sha256>", "visible": [0, 1300], "shadows": "receive_only", "outline_ids": "instance"}`. Bounds: `mesh_node` names an existing node; `visible` is `[start, count]` with `start + count ≤` the table's count; `shadows` `cast`, `receive_only` or `none`; `outline_ids` `instance`, `entity` or `none`.
- **Rendering:** the table converts once at admission into the renderer's existing instance structs in a static GPU buffer, so every pipeline (toon, prepass, shadow) reuses it. Each pass draws the visible `[start, count]` range as one batch; the whole set culls by its bounds. Per-frame CPU cost is O(1).
- **Simulation side:** the visible range is ordinary authored or simulation state (a few scalars, cheap to validate per tick). Tables sorted by `reveal_key` make "fill the pile" a prefix count.
- **Limits:** ≤ 32 sets per scene and ≤ 65,536 instances total. A generic exporter `scripts/blender/export_instances.py` writes tables from particle or geometry-node instances.

## Analytic bursts (`engine.instance_burst@1`)

```json
{ "mesh": "<glb>", "mesh_node": 0, "max_live": 512,
  "surface": { "kind": "dome", "center": [0, 0.1, 0], "radius": 3.2, "height": 1.4, "exponent": 1.6 },
  "bursts": [ { "start_tick": 12345, "seed": 7, "count": 24, "origin": [0, -3, 1],
                "target": { "center": [0, 0, 0], "radius": 2.5 }, "flight_ticks": 40, "apex": 2.0,
                "bounces": 2, "restitution": 0.35, "spin": 12.0, "settle_ticks": 20,
                "end": "sink", "end_ticks": 20, "palette_row": 2 } ] }
```

- Bounds: ≤ 32 bursts per component; `count` 1 to 256 per burst; `max_live` 1 to 1,024, and live instances summed over the scene ≤ 1,024; `start_tick` an integer ≤ 2^53 − 1; `seed` u32; `flight_ticks` 1 to 600, `settle_ticks` 0 to 600, `end_ticks` 0 to 120 (default 20), and their sum ≤ 600; `apex` 0 to 100 m; `bounces` 0 to 4; `restitution` 0 to 1; `spin` 0 to 64 rad/s; `palette_row` 0 to 255; positions and centers finite within ±10,000 m; `target.radius` 0 to 100 m. `surface.kind` is `dome` (`radius` 0.01 to 100, `height` 0 to 100, `exponent` 0.25 to 8) or `plane`; `end` is `sink`, `fade` or `hold`.
- Kinematics are a pure scalar function `burst_transform(burst, surface, i, tau_ticks: u64, frac: f32)` in `engine_model`: a parabola from a jittered origin to a hashed landing point inside the target disc on the surface `h(x,z)`, then 0–N damped hops, settling aligned to the surface normal, then sink or dither out over `end_ticks`, or hold until the game removes the burst. `tau_ticks = tick − start_tick` is an exact integer and `frac` is the interpolation fraction within the tick. It never takes the f32 material clock: that clock (`(tick % 60_000_000) as f32 / TICK_HZ`, `crates/engine_desktop/src/native/mobile.rs`) loses one-tick precision past about 1.7·10^7 ticks and wraps at 6·10^7, which an idle game with exact continuation reaches. Trigonometry uses `libm` only, so results are bitwise equal in native and Wasm.
- The renderer evaluates it on the CPU each frame at presentation time into the shared dynamic instance buffer, pixel-snapping each origin. Budget: 512 live instances in ≤ 0.15 ms on the desktop reference; behaviour is identical on every backend. Instances beyond `max_live` are skipped in list order and counted in the receipt.
- The simulation stores only the burst list: game systems append bursts and remove them after their end tick. Restoring mid-flight reproduces the same visuals. The renderer draws `ceil(count · burst_scale)` instances, a presentation-only quality cap. No physics bodies or per-instance entities are involved.

## Skinned characters at pixel scale

- Engine limits stay 64 joints in a uniform palette and 4 weights per vertex; a pixel-scale hero should plan for about 40 joints including sockets, ≤ 4k triangles and a few named materials mapped to ramp rows.
- The animation player (`engine.animation@1`, `engine_features`) gains `pose_step_hz`: absent (sample every tick) or a divisor of 60 (1, 2, 3, 4, 5, 6, 10, 12, 15, 20, 30 or 60). Sampling uses `position_ticks − position_ticks % (60 / pose_step_hz)`, an exact integer, and pose evaluation is skipped while that value is unchanged. Mid-step save and restore stay exact across native and Wasm.
- A deformed-position cache keyed by (asset, part, palette hash, morph hash) recomputes CPU bounds and picking vertices only when the pose changes, preserving exact picking; palette buffers persist instead of being created per frame.

## Renderer CPU work

Remove the per-frame entity clone; put receipts behind a diagnostics flag; pool skin and post buffers; deduplicate readiness and draw validation; intern string keys; skip scene-bounds computation when shadow bounds are authored; use a wgpu `PipelineCache` on Vulkan. Every existing native offscreen and browser golden hash must stay identical.

## Postcards

`capture_postcard(scale, include_ui)` renders the internal image (optionally with the UI overlay) into a copy-source target, reads back with `map_async` polled across frames (no stall), encodes PNG on a worker thread and hands the bytes to the host's `share.image` path ([platform services](platform-services.md)); the simulation never receives pixels. Bounds: `scale` integer 1 to 8, lowered until both sides are ≤ 2,048 pixels. The postcard equals the internal frame upscaled ×`scale` with nearest filtering, exactly, and no frame exceeds twice its budget during a capture.

## Schema register

| Schema or item | Owner crate | Class | Asset / entity references | Verification route |
| --- | --- | --- | --- | --- |
| `render_pipeline.pixel` (fit, overscan, snap, outlines, `pixel_rect` views) | `engine_model` schema; `engine_render` (`renderer_pixel.rs`) | A | none | `engine_model` bound tests; fit table, snap reconstruction and residual range in `engine_render` unit tests; component route; renderer route |
| `render_pipeline.post.tone_mapping`, `post.lut` | `engine_model`; `engine_render` tone module | A | `post.lut.texture`, `post.lut.blend_to` (texture, optional) | bound tests; 48 unlit colours byte-exact; identity LUT identical; ACES goldens unchanged; renderer route |
| `render_pipeline.environment.shadow` | `engine_model`; `engine_render` | A | none | bound tests; shadows shift exactly with the image; renderer route |
| `engine.toon_shading@1` (**folded into `engine.material@1.toon`**: the fields `parts`, `texture_mode: "row_index"`, `glint` and `dither` are on that component's `toon` object, see [toon materials](../reference/toon-materials.md); no second component is registered; `mode` is `shading`, `#rrggbb` `bands` stay linear `bands`, and `outline` is **folded into `engine.material@1.outline`**: `outline.silhouette` is `outline.strength` (optional 0 to 1, a `DstColor x strength` multiplier of the linear scene colour instead of the flat `color`; 1 draws nothing, absent keeps main's flat colour), `outline.crease` is `outline.crease` (0 to 1, default 0, additive linear level), and `outline.ids` is the existing `engine.instance_set@1.outline_ids`; see [material outlines](../reference/material-outlines.md#strength-crease-and-pixel-parameters)) | `engine_model` (`material.rs`); `engine_render` (`renderer_toon.rs`); material names in `engine_assets` | A | `palette` (texture, optional) | CPU band-selection reference; lit sphere pixel set equals the ramp colours; component and renderer routes |
| `engine.pixel_snap@1` | `engine_model`; `engine_render` | A | `group` entity reference, declared with `retain_entity_references_on_delete: true`: deleting the group root leaves the field unchanged and members draw unsnapped while the root is missing ([entity lifecycle](entity-lifecycle.md#explicit-reference-cleanup)) | sub-texel motion moves in whole texels; component route with a deleted-root case; renderer route |
| `engine.dither_fade@1` | `engine_model`; `engine_render` | A | none | coverage 0, 50 and 100% within ±1/16; complementary crossfade covers once; `mesh_lod` combination rejected; component and renderer routes |
| `engine.sprite@1` fields (`orientation`, `pixel_scale`, `depth`, `alpha`, `outline_ids`) | `engine_model` (`presentation2d.rs`); `engine_render`; `engine_cli` `engine sprites` | A | existing atlas texture | 16×24 frame covers exactly 16×24 internal pixels at any residual; existing sprite goldens unchanged; component and renderer routes; CLI preparation tests |
| `.instances` table | codec `engine_model`; import `engine_cli`; GPU upload `engine_render` | S | — | import negatives (each rejection above); round trip; exporter output imports (needs Blender, this Mac only) |
| `engine.instance_set@1` | `engine_model`; `engine_render` (`renderer_instance_sets.rs`) | A | `table` (instance_table), `mesh` (mesh) | 1,300 instances draw as one batch per pass; visible count k draws exactly the first k; CPU within 5% of 13 instances; component and renderer routes |
| `engine.instance_burst@1` and `burst_transform` | `engine_model` (pure function); `engine_render` (`renderer_bursts.rs`) | A (burst list); D (evaluated transforms) | `mesh` (mesh) | lands on the surface, no penetration; bitwise native/Wasm transforms including at tick 10^8; mid-flight save/restore gives identical captures; 512 instances ≤ 0.15 ms desktop; component and renderer routes |
| `engine.animation@1` `pose_step_hz` | `engine_features` | A | none | stepped sampling exact at 12 Hz; mid-step save/restore matches native and Wasm; component route |
| `engine.presentation_activity@1` | Defined and owned by [mobile hosts](mobile-hosts.md#frame-pacer) (a simulation resource the host reads, never writes); listed here only for its class | A | none | its route in mobile hosts |
| `k`, internal size, origin, residual, `ViewportMapping`, quality profile, pacer state, UI raster cache, GPU buffers, deformed-position cache, evaluated burst transforms, postcard bytes, `RenderStatus::Lost` | `engine_render` and the hosts | D | — | picking returns the displayed id at nine residuals; key stable across camera, post and rect edits; Lost status unit test; device route |

Game systems write bursts, activity hints and visible ranges before presentation; the renderer evaluates bursts from integer tick offsets (above) and material programs at their existing clock, and nothing it computes is fed back. Every class D resource is reconstructible from class A and S data, so device loss and suspension keep working. New components change the catalog, so games must derive visible ranges and bursts from durable progress rather than relying on exact checkpoints across builds.

## Asset and entity references

New fields that name content-hash assets join the built-in declarations (the same contract as `register_component_asset_references`, [asset dependencies](../reference/asset-dependencies.md)), so validation and export include them even while dormant (for example a LUT used only at night or an instance table revealed later): `instance_set.table` (instance_table) and `instance_set.mesh` (mesh), `instance_burst.mesh` (mesh), `material.toon.palette` (texture; the folded `toon_shading.palette`), `render_pipeline.post.lut.texture` and `post.lut.blend_to` (texture). `pixel_snap.group` is the only new entity reference; its policy is in the register above, and captures keep it as an authored UUID. No other new field names an entity.

## Verification

- **Unit:** schema bounds for every row in the register; the fit table above, including the clamped row; snap properties (reconstruction within 1e-9, residual range); a CPU band-selection reference; burst invariants (lands on the surface, no penetration, bitwise-equal native and Wasm results); instance-table import negatives.
- **Shaders:** WGSL validation and GLSL ES 3.00 translation for every new entry point (`cargo test -p engine_render`).
- **Native offscreen goldens** on macOS Metal (`scripts/check-pixel-presentation.py --output NEW_DIR`) on a primitives-only fixture `test-assets/pixel-art/`: every k×k block uniform; 48 unlit colours byte-exact; a pan sweep at 0.1-texel steps where internal frames are identical or shifted exactly one texel and the composed image shifts `round(δ·k)` pixels; outlines against a CPU edge mask from prepass readback, and outlines off byte-identical to before; sprite 1:1 texel exactness; instance prefix counts by id readback; dither coverage within ±1/16; picking at nine residuals; view targets under 8 MiB at 1179×2556; existing fixture hashes unchanged.
- **Browser:** `scripts/check-pixel-presentation-browser.mjs --output NEW_DIR` runs the same assertions on WebGPU and WebGL2 (which also covers WebView hosts). The first pixel-mode package creates both scripts and the fixture.
- **Simulation parity:** new components join the core render-extension conformance and the exact native/Wasm comparison.
- **Device:** soaks against [device lab](device-lab.md) budgets, on-device screenshots and 60 fps screen recordings checked for shimmer.
- Renderer changes follow the AGENTS.md route: Wasm Clippy, shader tests and real browser checks on both backends.

## Decisions taken at the freeze

The draft's open questions are closed for v1:

1. **Perspective moments.** Snapping and sub-pixel compensation stay orthographic-only. A perspective camera is allowed, renders low-resolution with nearest filtering, and reports `snap: unsupported_perspective`.
2. **UI pixel size.** The UI raster divisor is an integer from 1 (device pixels) to `k`, chosen by the game and owned by [mobile hosts](mobile-hosts.md#device-scale-ui-rasterization). A game that wants UI pixels half the world pixels uses `max(1, floor(k/2))`, since `k/2` is not an integer on odd `k`.
3. **Tier B shadows.** The engine provides `map_size` 512 and shadows off through the quality profile; blob shadows are ordinary game meshes or decals. The default for tier B is set from device results with the other quality defaults.
4. **Multiple render targets on WebGL2.** Multiple targets by default, with the two-pass fallback only on adapter validation failure, reported in capabilities.

## Changes in the v1 freeze

- The 1:1 sprite layer is now called "pixel sprites", a style name that makes no claim about how the art was made; the motivating example's ramps are "fixed" for the same reason.
- "What exists" corrected against the renderer: the full-surface composition target and its removal in pixel mode, per-frame post uniform buffers, the 32 MiB of shadow textures, the fault-string device loss, and about 96 MB (not 100 MB) of HDR targets at 1179×2556.
- Added: contract conventions; the schema register (bounds, class, owner, references, route for every schema); a device-loss status; full bounds for the pixel block, LUT, toon, shadow, sprite, instance and burst fields; `fallback` semantics and the below-minimum fit; a clamped fit row; `subpixel_compensation` requiring overscan ≥ 1; the projection sized to the overscanned target; `pixel_rect` bounds; the palette-exact condition; `thresholds[0] = 0`; `unlit` colour; `end_ticks` for bursts; `pose_step_hz` as a divisor of 60; postcard bounds.
- Fixed: the `.instances` record layout (the listed fields total 36 bytes; a reserved u32 makes 40, and the header is defined); the `pixel_snap.group` delete policy (the engine never clears references on delete; the field is retained and the renderer draws unsnapped); the material-clock precision threshold (2^24 ticks, about 1.7·10^7); the burst cost budget aligned to ≤ 0.15 ms for 512 instances; the toon example's material names made generic.
