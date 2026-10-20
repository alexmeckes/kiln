# Pointer input and explicit world planes

Browser and native desktop players sample a world-space camera ray into
`InputSample.pointer_ray` at each input boundary. The renderer's read-only
`pointer_ray(nx, ny)` uses normalized viewport coordinates in `[0, 1)`; outside
coordinates return no ray. Perspective rays start at the eye, while orthographic
rays have parallel directions and distinct origins. Sampling again accounts for
camera motion even when the cursor has not moved.

Use `engine.input_map@1` to project onto an explicitly authored plane. This XZ
example maps world X from -16 to 16 into the registered action's -1 to 1 range:

```json
{
  "bindings": [{
    "kind": "pointer_plane_axis",
    "axis": "x",
    "normal": [0, 1, 0],
    "offset": 0,
    "action": "aim_x",
    "min": -16,
    "max": 16
  }]
}
```

Add an equivalent `"axis": "z"` binding for `aim_z`. Register those logical
actions in the game plugin. Axis choices are x/y/z. The plane equation is
`dot(normal, point) = offset`; the normal must have squared length within 0.001
of 1, and the finite offset must be within ±100,000. Action ranges must increase,
with finite endpoints within ±10,000. Projection clamps to the range. A parallel
ray, a plane behind the eye, or no observed ray produces a zero action. Zero is
also the center of a valid range; code needing validity must inspect the optional
intersection, not infer validity from the action value.

Rust consumers can call `pointer_plane_point` with the recorded ray. Ray origins
are bounded to ±1,000,000 and directions must be unit length with the same
squared-length tolerance. Hits beyond 1,000,000 units along the ray or outside
±100,000 world coordinates return no point. Malformed rays or planes return an
error. These are planar intersections, not physics collision picks.

The ray is a device observation, not authoritative camera state. Record the raw
sample before mapping, or record the resulting logical input for normal scenario
replay. Replay must not reconstruct a past ray from a current camera. Saves retain
logical action state through the existing input-context contract; focus loss,
viewport exit and capture reset release device observations. Existing raw tapes
without `pointer_ray` deserialize to no ray.

The legacy `pointer_world` / `pointer_axis` API remains a world XY observation
available only with a 2D camera. It is not populated from the new ray. Mobile
hosts currently expose virtual/touch controls rather than this desktop cursor-ray
adapter. Unlocked motion and wheel input are separate observations; pointer lock
is not provided by this API.

Verification: `input_pointer` tests exercise validation and no-hit cases;
`verify_features.mjs` compares complete native/Wasm results including oblique
planes and JSON input replay. `check-follow-camera-browser.mjs --output NEW_DIR`
uses real browser pointer events on both WebGPU and WebGL, checks stationary
camera changes, viewport exit, save continuation and draw purity. The native
player fixture checks mapped XZ aiming, legacy XY isolation and exact saved
continuation in Wasm. Native fixture device events are scripted, not evidence of
physical mouse hardware.

## Motion and wheel units

Unlocked `mouse_delta` is the change in logical viewport coordinates: CSS pixels
on the browser and logical window pixels on native desktop, positive right/down.
Framebuffer density does not multiply it. The first observation after capture
reset or viewport entry establishes a fresh motion origin; it contributes no
jump. The observed pointer position is separately retained for camera resampling.

`wheel` is downward-positive logical pixels. DOM pixel events retain their value,
line events use 24 pixels per line, and page events use the canvas's logical
height. Native line events use the same 24-pixel conversion; physical pixel events
are divided by the window scale and their upward-positive Y is reversed before
UI/gameplay routing. A bound browser wheel action prevents page scrolling.
Per-tick accumulated motion/wheel values are clamped to ±10,000 and consumed once.

A physical wheel notch has no standard number of lines or pixels across devices
and OS settings. Authors should expose sensitivity or use sign-based zoom steps;
unit conversion cannot promise identical physical-notch magnitudes. Unlocked
motion still stops at the window edge. Pointer lock remains unimplemented; use
explicit plane aiming for an absolute top-down cursor rather than integrating an
unbounded virtual cursor from unlocked deltas.
