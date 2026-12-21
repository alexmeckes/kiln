# Independent world render resolution

`engine.render_pipeline@1.resolution` controls the primary world's render target
and its placement in the window. Omit it to preserve full-surface rendering.
The UI overlay and named secondary-view composition keep their existing surface
coordinates and resolution. No camera, physics or simulation data is rewritten.

For a proportional reduction, use:

```json
{ "resolution": { "scale": 0.5, "filter": "linear" } }
```

For a fixed pixel image with integer enlargement and centered bars, use:

```json
{
  "resolution": {
    "size": [320, 180],
    "fit": "integer",
    "filter": "nearest",
    "backdrop": [0.05, 0.04, 0.08]
  }
}
```

These are fields of an ordinary guarded render-pipeline component; discover its
contract through `engine discover` or `engine schema` and publish through the
existing scene operations. This is independent of the broader planned
[`pixel` presentation block](../architecture/pixel-presentation.md): it does not add object snapping or palette-exact tone mapping. Pixel mode has its own camera snap, residual compensation and picking through the pixel fit; the two blocks cannot be combined.
[Material silhouettes](material-outlines.md) have a separate opt-in contract. The
bounded `snap_camera` option below independently quantizes the primary camera.

## Sizing and placement

| Field      | Contract                                                                                                                                  |
| ---------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `scale`    | Finite 0.125–1, default 1. With no `size`, round each surface dimension times this factor, with a minimum of one pixel.                   |
| `size`     | Optional fixed integer dimensions, each 16–4096. Requires `scale` to remain 1. Existing device and render-target byte limits still apply. |
| `filter`   | `linear` by default, or `nearest`. Applies only to primary-world upscaling; secondary views retain their existing filter.                 |
| `fit`      | `stretch` by default. `contain` and `integer` require fixed `size`.                                                                       |
| `snap_camera` | Boolean, default false. Quantize the primary orthographic/2D presentation camera in its view plane; perspective remains unchanged with an `unsupported_projection` receipt. |
| `subpixel_compensation` | Boolean, default false. Compensate the supported camera’s snap residual in primary composition; requires `snap_camera` and `overscan >= 1`. |
| `overscan` | Integer 0–4, default 0. Extra internal texels on each edge, outside the visible image. Included in target budgets. |
| `backdrop` | Three encoded sRGB channels in 0–1, default black. Fills uncovered surface pixels.                                                        |

`stretch` fills the surface and may distort fixed-resolution content when aspect
ratios differ. `contain` chooses the largest aspect-preserving rectangle inside
the surface, rounds down to whole surface pixels and centers it. Rounding can
introduce a subpixel-equivalent aspect difference and one-pixel asymmetric bars.
`integer` uses the largest fitting whole-number enlargement. If the surface is
smaller than the fixed image, it falls back to `contain`; the report marks
`integer_fallback: true`. The authored filter remains in effect during fallback.

The render camera uses the internal target aspect. Authored 2D camera inset
layout uses the displayed world viewport's logical dimensions. Changing scale
does not change an authored camera height; odd-size target rounding can slightly
change aspect. UI anchors and UI input still use the whole surface.

## Orthographic camera snapping

Add `"snap_camera": true` to `resolution` to keep subpixel camera translation
from continuously sliding the primary world image. This also works without a
fixed size or reduced scale; the resolved internal height defines the grid.
Perspective cameras are unsupported and render unchanged. Named secondary views
retain their existing cameras.

For an orthographic camera with visible height `H` and internal target height
`h`, one grid step is `H / h` world units. The renderer projects the unsnapped
camera target onto its view-plane right and up axes, rounds each coordinate to
the nearest step (half steps away from zero), and shifts the effective eye and
target together. The grid is anchored at the world origin. Depth, rotation,
clipping and orthographic height retain their source values. Changing rotation,
zoom or internal dimensions establishes a new grid. Display stretching can make
horizontal and vertical surface pixels differ in size; the grid still refers
to internal pixels.

The effective camera is derived afresh from the unsnapped source. Repeated draws
never accumulate snap offsets. `camera_json()` retains the source camera, and
checkpoints retain the exact authored `snap_camera` flag and camera components.
This is a presentation operation: it never changes simulation transforms,
velocity, interpolation samples or save authority. Moving objects continue to
move normally through the camera-relative image; their positions and vertices
are not snapped. With compensation disabled, a camera may jump one internal
pixel at a grid boundary. The optional compensation below addresses that motion;
frame pacing and the full frozen `pixel` block remain separate.

With snapping alone, drawing, visibility/LOD, projected points, gizmos, picking
and pointer/plane queries use the same effective camera, including the existing
surface-to-world viewport mapping. The option is live configuration and does not allocate render
targets. Device reconstruction and resize derive the camera again from source.
`viewport_mapping_json().camera_snap` reports `enabled`, `applied`, `reason`,
`world_step` (null when inactive) and world-space `offset`. Reasons are `disabled`,
`orthographic`, `unsupported_projection` and (only for compensated mode)
`precision_limit`; `applied` means the supported policy is active even if the
current offset is zero. `crop_offset_internal` reports the primary composition
shift in internal texels, with top-left image coordinates; it is zero for
secondary/perspective paths and precision fallback.

## Compensated scrolling and overscan

For a stable low-resolution grid with finer camera scrolling, use:

```json
{
  "resolution": {
    "size": [320, 180],
    "fit": "integer",
    "filter": "nearest",
    "snap_camera": true,
    "subpixel_compensation": true,
    "overscan": 1
  }
}
```

`size` and the reported `internal` dimensions remain the **visible** world image.
The allocated `target` adds `2 * overscan` to each dimension. For example, the
320×180 image above renders into 322×182 texels, then crops its guard border.
The orthographic raster camera expands its view to retain the same world units
per internal pixel. Geometry in the margin is rendered normally; the compositor
never reveals unrendered edges during the bounded half-texel snap residual.

Composition offsets the crop by the difference between the original and snapped
camera positions, expressed in internal texels. With nearest filtering at 4×
enlargement, a quarter-internal-pixel camera movement can move the displayed
image by one surface pixel rather than waiting for a four-pixel jump. This
retains sharp sampling; it does not interpolate simulation or promise smooth
motion below a physical pixel. Linear filtering remains available and blends
texels. Zoom and rotation still establish a new grid. At extreme world-coordinate/zoom
ratios, f32 cannot represent a sufficiently small snap step. If the represented
camera shift exceeds the bounded half-texel residual, compensated mode falls
back to the source camera with zero crop shift and reports `precision_limit`.
It never clamps the crop independently of the camera or exposes unrendered edges.
Legacy snap-only behavior is unchanged.

Public picking, rays and world projection use the original visible camera when
compensation is applied, which is equivalent to the shifted crop of the expanded
snapped view. Ordinary rasterization still quantizes visible edges. Letterbox
bars remain outside the world. UI and secondary-view placement stay in surface
coordinates and receive no primary compensation.

Perspective cameras have no snap residual. They render their original projection
into the center of the padded target and use a fixed crop. Post-processing
still runs over the padded texture, so bloom/FXAA near the visible border may
differ from an unpadded image. Padding is independent
of camera projection, so switching projections or moving the camera does not
reallocate targets. Overscan without compensation is valid and uses a fixed crop.
Changing the overscan amount can allocate targets; toggling compensation with the
same padding does not. Guard pixels count toward the existing device-size and
256 MiB target limits, and rejected candidates retain the working renderer.

Only authored settings enter checkpoints. Crop offsets, expanded raster cameras,
resolved target dimensions and GPU resources are reconstructed per device.

## Input and device state

`SceneRenderer::viewport_mapping_json()` and the matching Wasm renderer method
report `surface`, visible `internal`, padded `target`, `overscan`, `viewport` (top-left surface-pixel x/y/width/height),
`filter`, `backdrop`, `integer_fallback` and `camera_snap`. These are device observations, not
saved gameplay state.

Picking, pointer rays, ground/XY plane queries, projected world points and editor
gizmos share that mapping. Inputs remain normalized top-left **surface**
coordinates. Letterbox pixels have no world hit or ray; plane queries return
JSON `null`. UI remains interactive in those regions. Secondary views remain
presentation-only and do not gain a picking API.

Resize resolves the policy again. Configuration changes pass through existing
candidate GPU admission and target budgets; rejected candidates retain the last
working configuration. Browser and native desktop recovery reconstruct targets
from the retained pipeline. Checkpoints store the authored policy, while actual
surface dimensions, fit decisions and GPU allocations are recreated per device.

## Cost and verification

Half scale in both dimensions quarters primary-world pixels on even-sized
surfaces. Shadow maps, geometry processing, CPU simulation, full-surface
composition, UI and separately sized secondary views retain their costs.
`capabilities_json().render_targets` reports cumulative allocation counters;
`render_pipeline` reports active/resident target bytes and resolved world dimensions. Allocation bytes are accounting, not driver residency.

Build the matching CLI and browser Wasm, then use:

```sh
cargo test -p engine_model --test it --locked -j2 -- render_pipeline::
cargo test -p engine_render --features native --test resolution --locked -j2 -- --nocapture
node scripts/check-render-resolution.mjs --output test-results/NEW-RESOLUTION
```

Run `node crates/engine_core/examples/verify_procedural_geometry.mjs` for exact
native/Wasm resolution-policy checkpoints and continued moving-triangle state
across save restoration; it builds both examples in the shared SDK cache.

The GPU checks reuse the instance fixture. They exercise nearest pixel blocks,
linear filtering, letterbox rejection/picking, resize, full-surface UI,
reconstruction and immutable saved simulation state. Native tests require an
available GPU; browser checks require pinned Playwright Chromium with both
WebGPU and WebGL2. The browser helper owns and closes its server/browser in
`finally`; neither check creates a game or private compiler cache.

Frame measurements record warmed CPU draw/submission wall time; they do not
establish GPU-only duration, display latency or physical-phone performance. Pixel
counterfactuals are checked within each backend; native/Wasm state parity does
not promise identical pixels across GPUs.

Target cache identity retains fixed-size versus proportional-size policy even when both currently resolve to equal dimensions: a later surface resize must preserve each admitted policy. Switching between those source policies can therefore prepare a new target set. Overscan participates in allocation identity and resize accounting. Changes to filter, fit, backdrop, camera snapping or compensation reuse admitted targets and allocate no textures when the padding is unchanged.

## Recorded fixture measurement (2026-10-28)

The existing 1,300-instance pile on Apple M5 Pro/Metal, WebGPU and WebGL2 used
20,447,232 tracked active target bytes at 1024×768 full resolution and 7,471,104
bytes at half scale: a 63.5% target-memory reduction. Full-surface composition
and shadow maps explain why this is not a 75% reduction in total renderer memory.

Twenty warmed native CPU draw/submission samples measured medians of 0.571 ms
full and 0.493 ms half (p95 0.793/0.775 ms). Browser timer quantization produced
approximately 0.1 ms medians and does not support a speedup claim. These are
small-fixture submission timings, not isolated GPU durations or an FPS guarantee.

The native GPU test and both browser backends passed nearest-block equality,
linear-filter counterfactuals, rejected-candidate retention, mapping/resize and
full-surface UI. Browser evidence also covers real pointer clicks, device-loss
recovery and exact saved-state/pixel restoration. The existing moving-triangle
fixture compares three authored policies, resolved viewport cases and complete
native/Wasm checkpoint continuation. Repeatable checks are above; local evidence
is in `test-results/render-resolution-native`,
`test-results/render-resolution-browser-input` and
`test-results/render-resolution-20261028`.


## Camera-snap acceptance (2026-10-28)

Run `cargo test -p engine_render --features native --test camera_snap --locked -j2`
and `node scripts/check-toon-browser.mjs --output NEW_DIRECTORY` for the small
triangle fixture. Native Metal and actual WebGPU/WebGL2 checked identical frames
for subpixel camera pans, exactly one internal pixel of translation at a grid
boundary, unchanged source camera/state, resize projection/picking/ray agreement,
exact saved restoration and no additional target allocations. Perspective output
and mappings match with snapping on/off. The helper also preserves the previous
PBR/unlit browser baselines when given `--reference BASELINE/report.json`.
Reports are retained locally in `test-results/camera-snap-native/report.json` and
`test-results/toon-browser/report.json`; these are bounded correctness checks,
not performance measurements or a physical-mobile certification.

## Compensated-scrolling acceptance (2026-10-29)

Repeat the shared scene with:

```sh
cargo test -p engine_render --features native --test camera_compensation --test camera_compensation_effects --locked -j2
node scripts/check-camera-compensation.mjs --output test-results/NEW-COMPENSATION
node crates/engine_core/examples/verify_procedural_geometry.mjs
```

The recorded run passed 45 Metal captures and 46 each on actual WebGPU and WebGL2.
It checks exact one-surface-pixel X/Y pans at 4× enlargement, positive/negative
snap crossings, rotated camera axes, border coverage, linear filtering, integer
fallback, resize, projected points/rays/picking and real browser pointer input.
Width-two outlines with one guard texel retain their shape across snap boundaries.
Surface UI and named secondary views stay fixed. Full checkpoints remain unchanged
and restored scenes reproduce the captured pixels. Excess target budgets are
rejected without replacing working targets; extreme coordinates report the
precision fallback. Camera motion keeps allocation counters unchanged.

A separate Metal effects check covers compute billboards, soft-particle depth
fading and opaque occlusion with padded perspective views, plus compensated
orthographic motion. All 31 prior PBR/unlit/toon/instance/burst/snap images per
browser backend remain byte-exact. Complete native/Wasm checkpoint and moving
geometry continuation matches for six resolution policies, including guard-only
and nearest/linear compensated settings.

At 192×192 surface and 48×48 visible internal size, tracked active targets use
211,968 bytes without padding, 217,456 with one guard texel and 223,168 with two.
These are allocation accounting and correctness checks, not GPU timing or
physical-mobile certification. Existing device-recovery and packaged-player
records retain their original source scope.

Evidence: `test-results/camera-compensation-20261028/`,
`test-results/camera-compensation-native/`,
`test-results/camera-compensation-browser/`, and
`test-results/camera-compensation-toon-regression/`. The browser helper closes
its owned server/browser in `finally`; all builds reuse the SDK cache.
