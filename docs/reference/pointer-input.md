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
hosts route an unconsumed touch to this pointer adapter (button 0, `pointer_world`
and `pointer_ray`), like the browser's touch path
([mobile hosts](../architecture/mobile-hosts.md#touch-routing)). Unlocked motion, wheel and
optional relative capture are separate device observations.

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
motion still stops at the window edge. Explicit plane aiming supplies an absolute
top-down cursor without integrating those unlocked deltas.

## Optional relative pointer capture

Set `"pointer_lock": true` on an `engine.input_map@1` component to opt in on
browser and native desktop hosts. The default is false. An unhandled primary
click in the gameplay viewport requests capture; authored UI clicks and touch
input do not. This flag is an optional preference, not a required-device admission
contract. Mobile adapters do not capture; embedded WebViews may not expose or may
refuse the browser API. They retain ordinary input. Browser `deviceState()` reports
`pointer_lock_supported`, actual `pointer_locked` ownership and a bounded refusal
reason; API presence alone is not evidence that a request will succeed.
The acquisition gesture is consumed immediately, including while
an asynchronous browser request is pending. Rejection leaves ordinary input
usable; the browser host reports its reason through `deviceState()`. A fresh
configuration may retry a previously refused browser request.

Captured motion uses relative device deltas and can continue beyond window edges.
It is bounded to ±10,000 per tick and consumed once, like ordinary motion. Browser
`movementX/Y` and Tao `DeviceEvent::MouseMotion` have device-dependent units and
acceleration; expose look sensitivity instead of promising identical physical
mouse travel across hosts. Recorded samples or mapped actions replay exactly.
The absolute pointer ray uses the viewport center while captured; it continues
to resample camera motion.

Escape, loss of focus/visibility, pause, save/load, viewport/device reset and scene
replacement release capture and clear held/button/motion history. Resuming never
reacquires it; another accepted primary gesture is required. A cancelled pending
browser request cannot later acquire ownership after a reset. Capture ownership
is host-only state and is never stored in a checkpoint. Mobile hosts retain their
explicit virtual/touch controls and do not request pointer lock.

`check-game-host.mjs` includes pending-grant/rejection/reset negative controls.
The real camera browser proof exercises acquisition, motion beyond viewport edges,
Escape/pause/reset release on WebGL and WebGPU. The native acceptance fixture
uses actual OS grabs with scripted motion, save/pause/focus release and complete
Wasm replay; it does not establish physical hardware delta equivalence.
