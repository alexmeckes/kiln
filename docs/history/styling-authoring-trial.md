# Fresh-agent styling trial

On 2026-10-29, a fresh Sol agent styled the existing camera-compensation fixture
using the repository's agent entry docs and public operations. The parent supplied
the fixture location and task boundaries, but no API request shapes. The agent
had no inherited conversation context. The baseline engine commit was `451e2f5`.

The task was a presentation study, not a new game: toon materials, per-object
outlines, a readable HUD/panel/button and compensated camera scrolling. The final
[authored fixture](../../scripts/fixtures/styled-presentation.scene.json) preserves
its source UUIDs and adds two simple spheres and a generic camera sequence. The
button is a visual style specimen with no gameplay action.

## Baseline observations

The measured interval began at the first logged engine inspection, after initial
instruction/documentation reads. It ended after authoring and verification:

| Observation | Recorded result |
| --- | ---: |
| Instrumented elapsed interval | 347.02 seconds |
| Logged commands | 39 |
| Summed subprocess time | 16.622 seconds |
| Guarded scene publications | 3 |
| Fallback from failed capture command to first images | 70.49 seconds |
| Custom capture harness | 170 formatted lines |

Discovery and guarded authoring worked. UI layout checks caught a footer that
clipped on a 390-pixel portrait viewport; the agent fixed it through another
public edit. Final landscape and portrait UI reports had no diagnostics, missing
glyphs or truncated labels. Native scenario assertions and saved continuation
passed. Browser screenshots on WebGPU/WebGL2 showed the styled scene, and exact
pixel checks verified quarter-internal-pixel camera pans at 4× enlargement.

Four commands failed. Two were agent mistakes (guessing a camera component name
and a CLI argument), one was a host sandbox restriction on loopback listening,
and one exposed a tooling gap: `feedback --captures` on a scene-only fixture
returned a raw `io_error` for missing `engine.toml`. The agent then had to assemble
a browser capture harness from renderer/UI modules. No build, new game, private
Cargo cache or export was created.

## Changes driven by the trial

[Guarded scene capture](../guides/scene-capture.md) now accepts the existing effects
`preview_scene` request and produces one image using the shared player UI and
renderer. It preserves original source/catalog guards, freezes runtime/asset bytes,
checks complete native/Wasm snapshots and checkpoints around rendering, and owns
its browser/server cleanup. It deliberately supports engine-only, manifest-free
fixtures. Independent games retain their native-feedback/publication capture paths.

Native feedback now returns `feedback_requires_manifest`, supported alternatives,
the relevant guide and `build_started:false`, instead of an unexplained file error.

The new exact comparison exposed a second defect in `Project::effects`: embedding
native typed snapshots with `json!` widened f32 values before encoding. For example,
`-0.65` became `-0.6499999761581421`, while Wasm's direct serialization emitted
`-0.65`. The preview now uses the existing direct wire-serialization helper for
snapshot, checkpoint, particles, trails and scene. A fractional-coordinate
regression proves that the old widening path would differ; comparisons remain exact.

## Follow-up and verification

The same agent then read the updated quickstart/capture guide and captured the
final fixture at tick 120 using one original guarded request. Four commands
(inspect, two captures and the old unsupported feedback request) completed in an
18.106-second measured interval. WebGPU at 960×540 and WebGL2 at 390×844 passed
complete state comparisons and visual inspection. Capture receipts measured
2.976 and 3.111 seconds. The old feedback request returned the new diagnostic and
started no build. No custom rendering code was needed.

This follow-up is **not a fresh or controlled agent-productivity benchmark**.
The agent already knew the scene, and baseline/follow-up intervals measure different
work. The supported conclusion is removal of the custom capture-harness detour,
not a claimed overall speedup factor.

Verification includes four feedback unit tests, eight effects/transport tests,
51 host checks (including fresh-output, source-byte, exact-state and request-bound
negative controls), CLI all-target Clippy, formatting, and actual capture on both
browser backends. Separate helper runs at 1280×720 also passed. No source/runtime
rebuild was required for the authoring trial or retry; the engine fix reused the
SDK cache to rebuild only the CLI. The original fixture remains unchanged.

Local detailed evidence: `test-results/styling-trial-20261029/` (requests, receipts,
timestamped command log, captures and baseline summary) and
`test-results/styling-gap-20261029/` (failure diagnostics, exact comparison evidence,
verification logs, helper receipts and retry report). These observations do not
certify gameplay quality, native GPU/audio/input, frame pacing or physical-mobile
support. Portrait integer-fit bars and the inert style button are intentional.
