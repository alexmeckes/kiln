# Authored follow cameras

`FeaturesPlugin` registers `engine.follow_camera@1`. Bind `target` to a transformed
entity's UUID. The camera samples completed movement, follows the target plus its
world-space `offset`, and optionally orbits through named yaw/pitch actions.
Only one enabled authored base camera is allowed. Smoothing and orbit state are
fixed-tick data and survive exact saves. Optional [camera composition](camera-composition.md)
selects disabled follow-camera providers or captured views with owned overrides,
interruptible blends and additive shake/recoil. It does not mix with camera2d.

The default `projection` is `"perspective"`, with `fov_y` in radians. For a
fixed-angle top-down or isometric view, use `"orthographic"`:

```json
{
  "target": "91000000-0000-4000-8000-000000000001",
  "projection": "orthographic",
  "ortho_height": 18,
  "offset": [0, 0, 0],
  "yaw": 0.7,
  "pitch": 1,
  "distance": 20
}
```

`ortho_height` is the vertical world extent, bounded to 0.1–4,000. The viewport
aspect determines horizontal extent. Distance places the eye and affects
clipping/obstruction, but does not zoom an orthographic camera. `near` and `far`
apply to both projections. An orthographic 3D camera remains a 3D camera: it does
not enable the XY world-pointer input intended for `engine.camera2d@1`. Use
[explicit pointer-plane bindings](pointer-input.md) for XZ or other 3D aiming planes.

The optional physics obstruction bridge sweeps the configured sphere toward the
eye. It does not sweep the entire orthographic viewing rectangle. A missing
target after initialization holds the last sampled view. Shared native/browser interpolation
smooths within one projection and snaps when projection changes. Rendering never
changes the camera's simulation or save state.

For blends and shake, opt into the separate [final camera obstruction bridge](camera-obstruction.md).
It resolves the composed view and retains requested/resolved placement diagnostics.

Inspect the registered descriptor for all orbit, follow and clipping bounds.
Verification uses `rig_camera` tests, `verify_rig_camera.mjs` for exact
native/Wasm continuation, and `scripts/check-follow-camera-browser.mjs --output
NEW_DIRECTORY` for actual WebGPU/WebGL projection, draw purity and save
continuation. The latter requires a matching native CLI and `web/pkg` build,
pinned browser tools, and a fresh output directory; it retains four PNGs per
backend and a JSON report without a separate compiler cache.
