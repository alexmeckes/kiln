# Pixel presentation for 3D scenes (design)

Status: **design, not implemented** (drafted 2026-10-26). None of the
`render_pipeline.pixel` block, toon shading, outlines, instance sets or analytic
bursts below exists yet; [implementation status](implementation-status.md) stays
authoritative. Companion designs: [mobile hosts](mobile-hosts.md) (UI raster,
pacing, quality tiers) and [device lab](device-lab.md) (measurement).

Motivating example: a portrait game renders a 3D scene with an orthographic
camera into a 270×480 internal image, upscales it ×4 with nearest filtering to a
1080×1920 phone, shades with hand-picked four-colour ramps and one-pixel
outlines, and shows a pile of about 1,300 coins plus coins flying in on every tap.
Small actors are hand-pixeled sprites drawn 1:1 inside the 3D world.

## What exists and what blocks the look

- Primary view targets are allocated at surface size (`crates/engine_render/src/renderer.rs`, `renderer_post.rs`). Tone and compose passes reconstruct with an explicit 4-tap bilinear filter (`post.wgsl`). An HDR target set for a 1179×2556 phone is about 100 MB.
- ACES tone mapping is always applied. With `hdr: off` the scene accumulates linear values in `Rgba8Unorm`, so dark palette colours cannot round-trip exactly.
- The render-target cache key is the whole `RenderPipeline` JSON plus size, so animating any pipeline field (a camera, exposure, tint) reallocates every target and the mobile host blocks on preparation.
- The surface-program hook runs before a fixed PBR, image-lighting and 16-light path; program output cannot bypass lighting or tone mapping ([renderer extensibility](renderer-extensibility.md)).
- The directional shadow box refits to all entity bounds every frame at 2048², so moving entities near the bounds shift shadow texels.
- Reusable today: orthographic cameras and fixed-size secondary views, automatic instancing (up to 50,000 instances), the Bayer LOD dither, a packed-depth opaque prepass that already redraws opaque geometry WebGL2-safely, GPU skinning (64 joints, 4 weights), nearest-filtered sprites, native offscreen capture with exact PNG readback ([native offscreen](native-offscreen.md)), and the saved-source pattern of [GPU particles](gpu-particles.md).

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
  tone (none|aces) -> LUT (nearest, optional dither crossfade)          [internal display, Rgba8UnormSrgb]
  pixel views composited at pixel_rect inside the internal image
compose: nearest ×k, crop or letterbox (backdrop), + residual offset -> surface   (no full-resolution composition target)
UI overlay (device resolution or integer divisor; cached; nearest) -> surface
present (frame pacer decides which vsyncs render)
```

New code goes into new modules (`renderer_pixel.rs`, `renderer_toon.rs`, `renderer_outline.rs` with `outline.wgsl`, `renderer_instance_sets.rs`, `renderer_bursts.rs`) so the large `renderer.rs` only gains hook points. The first package also splits today's `post.wgsl` and `renderer_post.rs` into separate compose and tone modules, so the nearest compose and the tone/LUT work land in different files. Every feature below is opt-in; default behaviour and existing golden hashes are unchanged.

## Allocation key and live configuration

The render-target `AllocationKey` contains only allocation fields: surface size, internal size, hdr, transparency mode, outline-target presence, shadow map size, and each view's id and size. Cameras, rects, opacity, order, exposure, tint, tone, LUT references, snap flags and outline thresholds are read live each frame. Post uniform buffers persist and are updated with `queue.write_buffer`. A prewarm call compiles the toon, outline and compose pipelines behind a splash screen. Capabilities report `target_allocations` and `pipeline_prepares` counters.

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

Bounds: `pixel_world_size` 1e-4 to 100 m; internal sides 64 to 1024 with max ≥ min; `overscan` 0 to 4; `fxaa` must be false; `fallback` is `letterbox` or `sharp_bilinear`.

### Integer fit

`k` is the largest integer ≥ 1 for which `ceil(W/k) ≥ min_w` and `ceil(H/k) ≥ min_h`. The internal size is `(min(ceil(W/k), max_w), min(ceil(H/k), max_h))` and the origin `floor((W − w·k)/2)` per axis: negative crops the edges, positive letterboxes with `backdrop`.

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

Internal images range from about 130k to 250k pixels, so fragment cost is small on every tier. Because `pixel_world_size` is constant, hand-pixeled sprites stay 1:1 and taller or wider devices see more world; games keep gameplay inside the minimum core and dress the set out to the maximum.

### Snapped camera and sub-pixel compensation

In pixel mode an orthographic primary camera gets `ortho_height = internal_h · pixel_world_size` (reported in the receipt). Perspective cameras render low-resolution with nearest filtering but are not snapped (receipt `snap: unsupported_perspective`).

Snap math runs in f64 on the CPU. With camera right and up vectors `R`, `U` (fixed by yaw and pitch), target `t` and `s = pixel_world_size`: `a = dot(t,R)/s`, `b = dot(t,U)/s`, `t' = t + (round(a)−a)·s·R + (round(b)−b)·s·U`, residual `r = (a − round(a), b − round(b))` with components in [−0.5, 0.5]. The eye moves with `t'`.

Compose samples internal texel `floor((p − origin)/k + m + (r.x, −r.y))` for surface pixel `p`, so the image moves in single physical-pixel steps while the internal grid never moves. Internal targets are `(w + 2m) × (h + 2m)`.

### Viewport mapping

One `ViewportMapping` is the single source of truth for screen-to-world conversion. `pick`, `pointer_ray`, `ground_point`, `project_world_points`, `screen_to_world_2d` and entity-bounds projection keep accepting normalized surface coordinates and convert through it (identity when pixel mode is off). `viewport_mapping_json()` serves native world taps and world-anchored UI ([mobile hosts](mobile-hosts.md#touch-world-taps-and-ui)).

### Pixel views

Views with `pixel_rect` (internal pixels) are composited into the internal image before upscaling, so they inherit the integer scale. Legacy `rect` views keep their behaviour.

## Tone, palette exactness and LUTs

- `post.tone_mapping`: `aces` (default, unchanged) or `none`, which is `clamp(color · exposure · tint)` with saturation and contrast still applied.
- With `hdr: off` in pixel mode the scene accumulation target becomes `Rgba8UnormSrgb`: it stores encoded values and blends in linear, so an unlit sRGB palette colour round-trips byte-exact. The RGBA16F path is also exact after encoding.
- `post.lut`: `{"texture": "<png sha256>", "size": 16, "filter": "nearest", "blend_to": "<png sha256>", "blend": 0.0, "blend_mode": "dither"}`. An N²×N strip applied in display space on the internal image. `dither` crossfades through a 4×4 Bayer pattern on the internal grid, so every pixel lands on LUT A or LUT B and the palette is preserved (day/night, seasons, time-lapse grading). LUT textures are ordinary admitted texture assets and export dependencies.

## Toon and unlit shading (`engine.toon_shading@1`)

```json
{
  "mode": "toon",
  "palette": "<sha256 of ramp atlas PNG>",
  "row": 0,
  "parts": { "belly": 1, "horn": 2, "wing": 3 },
  "row_offset": 0,
  "bands": ["#4a1e08", "#8a4214", "#c2741e", "#e8a43a"],
  "thresholds": [0.0, 0.10, 0.34, 0.72],
  "texture_mode": "none",
  "light_scale": 0.2546,
  "ambient_scale": 1.0,
  "glint": { "threshold": 0.75, "color": "#fffbe6", "shininess": 87 },
  "dither": 0.0,
  "outline": { "silhouette": 0.42, "crease": 0.0, "ids": "entity" }
}
```

- `mode` is `toon` or `unlit`. Colours come from a ramp atlas (`palette`, sampled with `textureLoad`, nearest) or inline `bands` (2–8 entries). `thresholds` strictly increase within [0, 64]; rows run 0–255.
- `parts` maps GLB material names to atlas rows, which requires `engine_assets` to keep material names per primitive (≤ 64 bytes).
- `row_offset` swaps palettes for cosmetics or seasons through a per-instance lane, so batches do not split.
- `texture_mode`: `none`; `row_index` (the base-colour texture's R channel selects the ramp row per texel, keeping hand-pixeled textures and face sheets palette-exact); `multiply` (non-strict art).
- Intensity: `I = light_scale · [lum(sun)·max(N·L,0)·shadow + Σ lum(c_i)·att_i·max(N·L_i,0)·localShadow_i] + ambient_scale·lum(ambient)·(0.55 + 0.45·max(n.y,0))`. The band is the largest `j` with `I ≥ thresholds[j]`; the colour is `atlas[row + offset][band]`. A Blinn glint at or above its threshold wins. Emission is added after the ramp. Fog applies only when `fog_density > 0`. The default `light_scale = 0.8/π` lets DCC sun strengths port directly.
- New fragment entry points `_engine_fragment_toon` and `_engine_fragment_unlit` share the existing vertex stage and are selected per batch through the material key, avoiding register pressure from the PBR uber path.
- Picking, collision and simulation are unchanged. Pixels near band thresholds may differ across GPUs; pixels are not a parity contract.

## One-pixel outlines

- With outlines enabled, the packed-depth prepass gains a second `Rgba8Unorm` target: an octahedral view normal (RG), the silhouette strength class (B) and an 8-bit id hash per entity or per instance (A). Multiple render targets are WebGL2-safe and no depth-texture sampling is needed; if a backend rejects them, two single-target prepasses are the fallback.
- A full-screen silhouette pass at internal resolution with a cross kernel marks pixel `p` as an edge when some neighbour `n` has `viewDepth(n) − viewDepth(p) > depth_threshold + depth_slope·viewDepth(p)` and a different id. It outputs `strength(p)` with a `DstColor × Src` blend and never reads scene colour.
- An optional additive crease pass uses normal discontinuity and a convexity test.
- Order: after the lit opaque pass, before OIT, transparency and XY sprites. Instances can outline individually; sprites (baked outlines), particles and transparent surfaces do not.

## Stability

- **`engine.pixel_snap@1`** `{"group": "<uuid>|null"}`: at draw time the group root's world translation snaps to the view-plane grid and the same delta applies to every member. Picking uses snapped geometry; simulation transforms are untouched.
- **Stable shadows** `render_pipeline.environment.shadow`: `{"bounds": {"center": [0,0,0], "radius": 9}, "map_size": 1024, "snap": true}`. A fixed light-space box with translation snapped to shadow texels; `map_size` 512, 1024 or 2048 is part of the allocation key. Without the block, today's refit applies.
- **`engine.dither_fade@1`** `{"fade": -1..1}` drives the existing LOD Bayer lane in every pass (dissolves, props rising or fading). Combining it with `engine.mesh_lod@1` on one entity is rejected.

## Hand-pixeled sprites in 3D

`engine.sprite@1` gains `orientation: xy|camera_plane`, `pixel_scale: true` (world size = frame pixels × `pixel_world_size`), `depth: quad|pivot` (pivot keeps a constant depth so sprites never clip partially into props) and `alpha: blend|cutout`. Cutout sprites draw in the opaque pass with depth write and may opt out of the outline id buffer. Pivots snap to the grid, so a 16×24 frame covers exactly 16×24 internal pixels. Fixed-tick sprite clips, rectangle picking and the `engine sprites` preparation operation (extended with `pixel_scale`) keep their contracts ([sprites](sprites.md)).

## Instance sets (`engine.instance_set@1`)

- **Asset** `.instances` version 1: a content-addressed binary table with magic, version, count ≤ 65,536 and conservative bounds, then 40-byte records (position f32×3, quaternion f32×4, scale f32, `palette_row` u16, `reveal_key` u16). Import rejects non-finite or unnormalized records and tables over 4 MiB.
- **Component:** `{"mesh": "<glb>", "mesh_node": 0, "table": "<sha256>", "visible": [0, 1300], "shadows": "receive_only", "outline_ids": "instance"}`.
- **Rendering:** the table converts once at admission into the renderer's existing instance structs in a static GPU buffer, so every pipeline (toon, prepass, shadow) reuses it. Each pass draws the visible `[start, count]` range; the whole set culls by its bounds. Per-frame CPU cost is O(1).
- **Simulation side:** the visible range is ordinary authored or simulation state (a few scalars, cheap to validate per tick). Tables sorted by `reveal_key` make "fill the pile" a prefix count.
- **Limits:** ≤ 32 sets per scene and ≤ 65,536 instances total. A generic exporter `scripts/blender/export_instances.py` writes tables from particle or geometry-node instances.

## Analytic bursts (`engine.instance_burst@1`)

```json
{ "mesh": "<glb>", "mesh_node": 0, "max_live": 512,
  "surface": { "kind": "dome", "center": [0, 0.1, 0], "radius": 3.2, "height": 1.4, "exponent": 1.6 },
  "bursts": [ { "start_tick": 12345, "seed": 7, "count": 24, "origin": [0, -3, 1],
                "target": { "center": [0, 0, 0], "radius": 2.5 }, "flight_ticks": 40, "apex": 2.0,
                "bounces": 2, "restitution": 0.35, "spin": 12.0, "settle_ticks": 20,
                "end": "sink", "palette_row": 2 } ] }
```

- Bounds: ≤ 32 bursts per component, ≤ 256 instances per burst, ≤ 1,024 live per scene, durations ≤ 600 ticks; `surface.kind` is `dome` or `plane`; `end` is `sink`, `fade` or `hold`.
- Kinematics are a pure scalar function `burst_transform(burst, surface, i, tau_ticks: u64, frac: f32)` in `engine_model`: a parabola from a jittered origin to a hashed landing point inside the target disc on the surface `h(x,z)`, then 0–N damped hops, settling aligned to the surface normal, then sink, dither out or hold. `tau_ticks = tick − start_tick` is an exact integer and `frac` is the interpolation fraction within the tick. It never takes the f32 material clock: that clock (`(tick % 60_000_000) as f32 / TICK_HZ`, `crates/engine_desktop/src/native/mobile.rs`) loses one-tick precision past about 10^7 ticks and wraps at 6·10^7, which an idle game with exact continuation reaches. Trigonometry uses `libm` only, so results are bitwise equal in native and Wasm.
- The renderer evaluates it on the CPU each frame at presentation time into the shared dynamic instance buffer, pixel-snapping each origin. About 512 instances cost under 0.1 ms and behave identically on every backend.
- The simulation stores only the burst list: game systems append bursts and remove them after their end tick. Restoring mid-flight reproduces the same visuals. The renderer draws `ceil(count · burst_scale)` instances, a presentation-only quality cap. No physics bodies or per-instance entities are involved.

## Skinned characters at pixel scale

- Engine limits stay 64 joints in a uniform palette and 4 weights per vertex; a pixel-scale hero should plan for about 40 joints including sockets, ≤ 4k triangles and a few named materials mapped to ramp rows.
- The animation player gains `pose_step_hz` (for example 12), quantizing sampling time and skipping pose evaluation while the quantized time is unchanged; mid-step save and restore must stay exact across native and Wasm.
- A deformed-position cache keyed by (asset, part, palette hash, morph hash) recomputes CPU bounds and picking vertices only when the pose changes, preserving exact picking; palette buffers persist instead of being created per frame.

## Renderer CPU work

Remove the per-frame entity clone; put receipts behind a diagnostics flag; pool skin and post buffers; deduplicate readiness and draw validation; intern string keys; skip scene-bounds computation when shadow bounds are authored; use a wgpu `PipelineCache` on Vulkan. Every existing native offscreen and browser golden hash must stay identical.

## Postcards

`capture_postcard(scale, include_ui)` renders the internal image (optionally with the UI overlay) into a copy-source target, reads back with `map_async` polled across frames (no stall), encodes PNG on a worker thread (≤ 2,048 px per side) and hands the bytes to the platform share request ([platform services](platform-services.md)).

## State classification

| Item | Kind | In checkpoints | Native/Wasm exact |
| --- | --- | --- | --- |
| `render_pipeline.pixel`, tone/LUT references, shadow block | Authored component | Yes | Yes (state) |
| `toon_shading`, `pixel_snap`, `dither_fade`, `instance_set`, `instance_burst`, sprite fields, `presentation_activity` | Authored or simulation data | Yes | Yes |
| `k`, internal size, origin, residual, viewport mapping, quality profile, pacer state, UI raster cache, GPU buffers, evaluated burst transforms, postcard bytes | Device / presentation state | Never | Not compared (pixels are not a parity contract) |

Game systems write bursts, activity hints and visible ranges before presentation; the renderer evaluates bursts from integer tick offsets (above) and material programs at their existing clock, and nothing it computes is fed back. Every new GPU resource is reconstructible from presentation state, so device loss and suspension keep working. New components change the catalog, so games must derive visible ranges and bursts from durable progress rather than relying on exact checkpoints across builds.

## Asset and entity references

New fields that name content-hash assets are declared through `EngineBuilder::register_component_asset_references` ([asset dependencies](asset-dependencies.md)), so validation and export include them even while dormant (for example a LUT used only at night or an instance table revealed later): `instance_set.table` and `instance_set.mesh`, `instance_burst.mesh`, `toon_shading.palette`, `render_pipeline.post.lut.texture` and `post.lut.blend_to`. `pixel_snap.group` is an entity reference with a declared policy: deleting the group root clears the reference on members (they draw unsnapped) and captures keep it as an authored UUID.

## Verification

- **Unit:** schema bounds; the fit table above; snap properties (reconstruction within 1e-9, residual range); a CPU band-selection reference; burst invariants (lands on the surface, no penetration, bitwise-equal native and Wasm results); instance-table import negatives.
- **Shaders:** WGSL validation and GLSL ES 3.00 translation for every new entry point.
- **Native offscreen goldens** on macOS Metal (`scripts/check-pixel-presentation.py --output NEW_DIR`) on a primitives-only fixture `test-assets/pixel-art/`: every k×k block uniform; 48 unlit colours byte-exact; a pan sweep at 0.1-texel steps where internal frames are identical or shifted exactly one texel and the composed image shifts `round(δ·k)` pixels; outlines against a CPU edge mask from prepass readback; sprite 1:1 texel exactness; instance prefix counts by id readback; dither coverage; picking at nine residuals; existing fixture hashes unchanged.
- **Browser:** `scripts/check-pixel-presentation-browser.mjs --output NEW_DIR` runs the same assertions on WebGPU and WebGL2 (which also covers WebView hosts).
- **Simulation parity:** new components join the core render-extension conformance and the exact native/Wasm comparison.
- **Device:** soaks against [device lab](device-lab.md) budgets, on-device screenshots and 60 fps screen recordings checked for shimmer.
- Renderer changes follow the AGENTS.md route: Wasm Clippy, shader tests and real browser checks on both backends.

## Open questions

1. Do any moments need a perspective camera? Snapping and sub-pixel compensation are orthographic-only.
2. Should UI pixels equal world pixels (`k`) or be one step finer (`k/2`)?
3. Tier B shadows: a 512 map or game-authored blob shadows?
4. Multiple render targets on every WebGL2 device in the matrix, or the two-pass fallback by default?
