# Native feedback screenshots

Add `--captures` to a single [native feedback](native-feedback.md) scenario to
see its running state without a Wasm build, export, window or audio device:

```sh
target/debug/engine feedback --project /absolute/game \
  --request /absolute/game/tests/advance.scenario.json \
  --captures /absolute/game/.engine/scratch/captures.json --timeout-ms 120000
```

This route requires an independent game with `engine.toml`. For a manifest-free
engine-only fixture, use [guarded scene capture](scene-capture.md); it reuses the
current SDK browser runtime without compiling or exporting.

The captures file is a JSON array. Create the output parent directory first;
each PNG path must be absolute, distinct and unused:

```json
[
  {"at": 0, "output": "/absolute/game/.engine/evidence/before.png", "width": 801, "height": 450},
  {"at": 30, "output": "/absolute/game/.engine/evidence/after.png", "width": 801, "height": 450}
]
```

HTTP `POST /api/feedback` and MCP `engine_feedback` take the same array in the
optional `captures` field alongside `scenario` and `timeout_ms`. Captures are
available for single feedback requests; batches and ordinary scenario requests
retain their CPU-only contracts.

## Timing and evidence

`at` is an input-frame boundary in `0..scenario.ticks`, not a simulation tick.
Pausing can leave several boundaries at the same tick. Capture runs after the
boundary's pause controls, checkpoint creation and live UI observations, before
the next input. It reads the original execution; save continuation still checks
the restored execution without writing a second set of images. Multiple requests
at one boundary capture the same state, and receipts retain request order.

Frames show the current completed state (`alpha = 1`). The shared native renderer
composes scene views, post-processing and the native UI painter, including bound
text, images and embedded fonts. No separate simulation or JavaScript rendering
implementation is involved. Use [packaged offscreen scripts](native-offscreen.md)
when testing fractional presentation or an exported executable.

Check `result.passed` and `result.captures`, not just the presence of a PNG.
Each receipt includes `index`, `at`, `tick`, `width`, `height`, `pixel_sha256`
(packed RGBA), `png_sha256` (file bytes) and `elapsed_ms`. `state_before` and
`state_after` contain complete `snapshot_sha256` and `checkpoint_sha256` digests;
`state_unchanged:true` requires both to match. `renderer_capabilities` describes
the device used. Per-capture time includes GPU initialization for the first image,
source checks, rendering, readback and PNG writing; it excludes compilation.
The enclosing feedback result supplies the exact source, simulation/authoring
identities and native executable hash. Complete simulation and save state are
checked before and after capture. Asset bytes are pinned and rechecked, as are
the original game and scene sources; an intervening change invalidates the run.

This is local development evidence (`acceptance:false`). A native PNG establishes
what this GPU rendered, not matching browser pixels, physical input, audio or
mobile support. Follow with `verify --mode iteration` for exact native/Wasm state
and saves, and target-specific verification for device acceptance.

## Bounds and build effects

One request permits at most 16 images, each 1–2048 pixels per side. Bounds, input
boundaries and fresh output paths are validated before compilation or startup.
Outputs use create-new writes; existing images are never overwritten. Earlier
images can remain if a later capture, source recheck or worker deadline fails.
Such files are incomplete evidence, not a successful feedback result.

Only requests containing captures enable the optional GPU capture dependency in
the project's native dev executable. Ordinary feedback stays CPU-only. Both
routes use the same project-owned Cargo cache and selected game factory; neither
creates or selects a paired publication. The first capture build can compile GPU
dependencies, so record cold setup separately from warm edit-to-image latency.
GPU initialization, rendering and readback are inside the existing supervised
worker deadline; compilation is outside it. No persistent renderer process is
left behind.

## Repeatable check

```sh
python3 scripts/check-native-feedback-capture.py \
  --owned-project examples/workshop-game \
  --output test-results/NEW_CAPTURE_CHECK
```

This reuses the existing Focus ability and its scenarios. It checks actual PNGs,
repeated frames, pause boundaries, unchanged complete state/save continuation,
invalid requests and fresh paths. It measures warm gameplay-code edits through
image delivery with Wasm tooling deliberately unavailable, preserves selected
publications during native work, then verifies the full declared native/Wasm
suite. Source edits are restored and the disposable project cache is cleaned in
`finally`; use `--keep-build-cache` only for an immediate investigation. Shared
host timings are observations, not an isolated performance guarantee.

The [recorded check](native-feedback-capture-acceptance.json) produced real Metal
PNGs and passed all 11 native/Wasm scenarios and save continuations. Three warm
source edits measured a 4.9-second median through image delivery; unchanged-code
capture commands measured 3.6 seconds. The initial cold capture took 389 seconds,
mostly dependency compilation. The existing packaged offscreen checks also passed.
Full window/input/audio/save-relaunch acceptance remains pending because that
run's desktop was locked; offscreen evidence does not substitute for it.
