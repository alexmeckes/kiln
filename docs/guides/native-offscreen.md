# Native offscreen capture

A native player compiled for its package's game factory accepts
`--offscreen --script SCRIPT.json --report NEW_REPORT.json`. This path creates a
native GPU renderer **without a window, display handle, surface or Tao event
loop**. It opens no audio device. CPU package/factory/content verification remains
mandatory. The ordinary `--verify` path remains CPU-only.

For development screenshots without an export, use
[native feedback captures](native-feedback-capture.md). Both routes share the
render-only capture implementation and native UI painter.

Use an existing native export or the engine's existing native fixture. Do not run
a bundled executable against a custom factory's package. For example:

```sh
engine-native --resources PACKAGE/Resources --offscreen \
  --script capture.json --report /absolute/existing-directory/report.json
```

```json
[
  {"op": "step", "input": {"actions": {"move": 1}}},
  {"op": "capture", "output": "/absolute/existing-directory/frame.png",
   "width": 800, "height": 450, "alpha": 0.5,
   "observe_entities": ["cb000000-0000-4000-8000-000000000001"]}
]
```

`step` advances one fixed tick using logical input, including registered ordered
messages. Capture never advances time. `alpha` defaults to 1 and optionally samples
the shared presentation history at 0..1. Entity transforms, camera, joints and
world UI anchors use the same sampled pose as the desktop/browser adapter. An
optional `camera` object follows the authored secondary-view camera contract and
replaces the sampled camera for that image. Without a scene/follow camera or an
explicit override, each capture frames its currently admitted geometry. At most 16 canonical UUIDs may request
sampled visual-transform and resolved UI-rectangle observations in each receipt.

The composed PNG includes primary and named views, post-processing, diagnostic
geometry and the same native UI painter/image/outline-font path as the windowed
player. DOM-only browser features remain outside this native contract. Every
capture admits the current declared render assets. A pending world transition or
unloaded terrain/tile pages is rejected explicitly; this host does not activate
travel, fetch pages or consume wall-clock/device input. Use an admitted scene or
session for those captures.

A script is at most 1 MiB, with 1..4,096 operations and 1..64 captures. Dimensions
are 1..2,048 per side, at most 4,194,304 pixels. GPU transfer uses aligned rows,
removes padding into top-left packed RGBA8 and encodes sRGB RGB in PNG. Readback
waits at most 10 seconds for GPU work and 1 second for its completion delivery;
device failures propagate. The additional final target and padded CPU transfer
are separately bounded by these dimensions. Resizing invalidates prior readback
until another successful draw.

Output parent directories must already exist. PNG paths must be distinct, and the
report and every PNG must be fresh. The host validates paths, generic input,
camera bounds and dimensions before GPU creation or ticks. Atomic create-new file
opens also protect against races; existing files are never overwritten. A later
failed operation can leave earlier successful images, and the process reports
failure rather than publishing a passing report.

Host requests run only with an explicit `--data-dir`. Even then a run starts without the
durable progress stored there unless `--restore-progress` asks for it, so a tape stays
reproducible; see [durable progress](native-player.md#durable-progress).

Receipts include dimensions, exact simulation tick, actual sampled f32 alpha
(and the requested alpha), SHA256 of the
packed RGBA pixels and unchanged complete-state SHA256. The final report carries
the complete authoritative state for native/Wasm comparison. These hashes do not
promise matching pixels across GPUs or backends.

The library path is `SceneRenderer::create_native_offscreen`, ordinary asset and
pipeline admission/drawing, then `capture_rgba`. It takes presentation data only;
callers own simulation ticks and UI preparation. The returned `CapturedFrame`
provides packed pixels, their hash and PNG encoding. `scripts/check-native-player.py`
exercises real headless GPU captures, odd-width row padding, repeated images,
fractional transforms/UI, exact native/Wasm state and invalid/fresh-path controls.
No mobile-host behavior is claimed.
