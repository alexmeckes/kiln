# Native feedback screenshots

Use one [native feedback](native-feedback.md) run to check gameplay and inspect
the HUD. From the SDK root, try Signal Run's pulse and save scenario on a machine
with a native GPU.

```sh
PROJECT="$PWD/examples/action-game"
mkdir -p "$PROJECT/.engine/evidence"
FRAMES=$(mktemp -d "$PROJECT/.engine/evidence/pulse.XXXXXX")
target/debug/engine feedback --project "$PROJECT" \
  --request "$PROJECT/tests/pulse-hud.scenario.json" \
  --capture-ui "$FRAMES" --timeout-ms 120000
```

`--capture-ui` expands the scenario's `ui_observations` in request order.
For example, `ui-01-at-1.png` is the second observation, after one tick.
Use an existing directory with unused filenames each run. The CLI accepts
1–16 observations with whole-pixel viewports and no layout-only scroll overrides.
Each dimension must be 1–2048 pixels. Check `result.passed` and
inspect the PNGs for contrast, framing and readability. Assertions check state
and layout, and a passing run alone cannot establish visual quality.

## Choose other frames

For arbitrary frames, use `--captures` instead. Both options work on a single
scenario without a Wasm build, export, window or audio device.

```sh
target/debug/engine feedback --project /absolute/game \
  --request /absolute/game/tests/advance.scenario.json \
  --captures /absolute/game/.engine/scratch/captures.json --timeout-ms 120000
```

This route accepts independent Rust games and scripted projects with
`engine.toml`. With the default SDK, a scripted project renders during its
in-process feedback run without a Cargo build. For named events, comparison
and approval use [visual verification](visual-verification.md).
For a manifest-free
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

For repeated edits, send the same array as `captures` on each JSON line of
`engine feedback-session --project ROOT`. Use a fresh output filename for each
request. The session retains the verified executable and process between
requests. Each capture request initializes and releases its own GPU resources.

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

For an independent Rust game, the first capture normally compiles GPU dependencies into the project's
private native dev worker. Subsequent captures reuse the project's Cargo cache.
Ordinary feedback only needs the CPU worker.

For a project that frequently needs screenshots after compiler-cache cleanup,
enable capture in the [native wrapper](visual-verification.md#scope-of-the-evidence).
Keep its existing path and other feature settings. Then run
`engine build --project ROOT --profile dev` once. The paired build now pays the
GPU compilation cost up front and retains one capture-capable native executable
in the normal publication. Its receipt has `provenance.native_capture: true`.

On a matching dev publication, `feedback --captures` returns
`build_route: "publication"`, the original `build_id` and zero
`timings_ms.native_cargo`. It still runs the scenario and renders each requested
frame on the GPU. A renderer source edit rebuilds both the opted-in native
worker and Wasm on the next paired build. A missing capability, stale build,
or damaged package falls back to the project-private native capture build.

GPU initialization, rendering and readback are inside the existing supervised
worker deadline; compilation is outside it. The offscreen renderer is released when the request completes.

## Repeatable check

To test the retained executable after compiler-cache cleanup, use a disposable
Workshop with a capture-capable dev publication in the same build environment:

```sh
python3 scripts/check-workshop-edit-loop.py --owned-project /absolute/workshop-copy \
  --cases hud --require-publication --output test-results/NEW_RETAINED_HUD_CHECK
```

The check requires publication reuse for the first image and every measured edit,
compares the rendered colors, and verifies the save continuation. It restores
the scene and releases the disposable compiler cache.

To compare a session with one-shot capture across 12 HUD edits, run:

```sh
python3 scripts/check-workshop-feedback-session.py --owned-project /absolute/workshop-copy \
  --hud --output test-results/NEW_SESSION_HUD_CHECK
```

This check also switches between CPU and GPU requests, rejects duplicate output
paths, and compares every pair of PNGs and save continuations.

On one Mac, 12 alternating Workshop HUD edits using a capture-capable publication
took 767 ms median as one-shot commands and 489 ms in a session. Every PNG and
complete scenario result matched. The first session screenshot took 789 ms and
compiled zero artifacts. On the same fixture with a CPU-only publication, the
first screenshot compiled 52 artifacts in the private project cache and took
199 seconds. Subsequent edits measured 1,046 ms one-shot and 483 ms in a session.

On December 2, 2026, two CLI versions ran the same Workshop publication on
one Mac after removing the project's Cargo cache before each run. The first
HUD screenshot took 327.23 seconds and compiled 274 artifacts through Cargo.
Reusing the published executable took 4.17 seconds and compiled zero artifacts.
Across the next three edits, median times were 1.00 and 0.86 seconds respectively.
All four PNGs matched byte for byte, as did the scenario and save-continuation
results. These timings start after the opt-in paired build.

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

The recorded check produced real Metal
PNGs and passed all 11 native/Wasm scenarios and save continuations. Three warm
source edits measured a 4.9-second median through image delivery; unchanged-code
capture commands measured 3.6 seconds. The initial cold capture took 389 seconds,
mostly dependency compilation. The existing packaged offscreen checks also passed.
Full window/input/audio/save-relaunch acceptance remains pending because that
run's desktop was locked; offscreen evidence does not substitute for it.
