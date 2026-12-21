# Capture an engine-only scene

Use this helper to see a small scene-only fixture without writing a browser
harness, creating a game project, compiling, or exporting. It reuses the guarded
[complete-scene preview](../reference/effects-preview.md), current Rust/Wasm runtime, renderer
and player UI. Each invocation captures one fixed-tick endpoint on one backend.

For an independent game with `engine.toml`, use [native feedback captures](native-feedback-capture.md)
or [retained debugger batch capture](../history/batch-capture.md) instead. This helper rejects
manifest projects and prefab/world/recipe dependencies; it does not replace the
game's factory with a generic one or strip unsupported gameplay components.

## Observe, then capture

Use a manifest-free fixture directory containing the scene and its imported
`assets/`. The small [styled presentation fixture](../../scripts/fixtures/styled-presentation.scene.json)
is a complete example. Set absolute paths to avoid depending on the current shell
directory:

```sh
SDK=/absolute/gameengine
ENGINE="$SDK/target/debug/engine"
PROJECT=/absolute/scene-fixture
mkdir -p "$PROJECT/.engine/scratch"
```

Put `{"action":"inspect","scene":"styled.scene.json"}` in
`$PROJECT/.engine/scratch/inspect.json`, then observe the original guards:

```sh
"$ENGINE" effects --project "$PROJECT" \
  --request "$PROJECT/.engine/scratch/inspect.json"
```

Copy that response's `result.document_revision` and `result.validation_catalog`
into `$PROJECT/.engine/scratch/capture.json`:

```json
{
  "action": "preview_scene",
  "scene": "styled.scene.json",
  "ticks": 120,
  "seed": 17,
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG"
}
```

These are the existing `effects preview_scene` fields, not a separate request
language. The helper never refreshes guards. After an authored change, inspect and
reconsider the intended preview before preparing a new request.

```sh
node "$SDK/scripts/capture-scene.mjs" \
  --project "$PROJECT" --request "$PROJECT/.engine/scratch/capture.json" \
  --output "$PROJECT/.engine/evidence/style-webgpu" \
  --backend webgpu --width 960 --height 540
```

Use a fresh output directory each time. Repeat with `--backend webgl` for WebGL2,
or `--width 390 --height 844` for a portrait observation. Read `capture.png` and
`capture.json`; a leftover PNG alone does not establish success. `--help` lists
all options. `--engine` and `--web` can select matching SDK artifacts; defaults
resolve relative to this script, so the command also works outside the checkout.

## What the result establishes

The helper checks the native preview's complete snapshot and checkpoint against
Wasm before admission, after rendering, and after the screenshot. It uses exact
JSON values, including signed zero, rather than checking only state hashes.
Mismatch diagnostics retain the original values; the helper does not round floats
to manufacture parity. Shared resource admission, camera configuration, player CSS
and `GameHostUi` supply world and UI pixels. Drawing never advances the preview.

The request's original source/catalog guards are checked again before success.
The CLI executable is pinned and rechecked. Runtime files and fixture asset bytes
are frozen for the run, and content-addressed assets must match their hashes.
The receipt records source/request/runtime/helper identities, backend, camera,
layout, image hash, tick and elapsed time. It is a source-tree preview receipt,
not a verified game publication or a claim that SDK artifacts match current Rust
source. Use matching built CLI/Wasm files; this tool never builds them.

Browser/server resources are closed before a passing receipt is written. Failure
can retain requests, mismatch reports or an image for diagnosis, but produces no
passing `capture.json`. The empty temporary server directory is removed on both
success and failure. No compiler cache or game package is created.

## Bounds and prerequisites

- Current matching SDK CLI and `web/pkg`, Node, pinned npm dependencies and
  Playwright Chromium with the requested backend. Loopback listening must be allowed.
- One engine-only scene, at most 512 entities and 0–600 initial ticks; existing
  complete-scene preview validation rejects unsupported gameplay.
- Dimensions 1–2048 per side, device scale 1; default 1280×720. No live input,
  audio playback, real-time pacing or custom camera override.
- Default deadline 120 seconds, configurable from 100 ms to 600 seconds.
- Scene/request files at most 8 MiB each; at most 512 content assets totaling
  256 MiB, each at most 32 MiB. The fixture asset directory has at most 2048 entries.
  Runtime files are bounded separately to 256 MiB; PNG output to 32 MiB.
- Source-tree previews do not establish native GPU pixels, native UI behavior,
  package integrity, physical-mobile support or matching pixels across backends.

Run `node scripts/check-capture-scene.mjs` for admission, exact-state and
filesystem guard regressions; it also runs in `npm run test:host`. Real GPU
acceptance uses the capture command above on each backend. The
[styling trial](../history/styling-authoring-trial.md) records why this helper was added and
separates agent mistakes, host restrictions and engine defects.
