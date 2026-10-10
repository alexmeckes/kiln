# Build, authoring and verification scripts

Run commands from the repository root. Start with the relevant row in the
[code map](../docs/code-map.md); it identifies the smallest useful check for a
change. The [agent quickstart](../docs/agent-quickstart.md) describes public
operations. Scripts are callers of those operations, not alternate engine APIs.

## Choose the right entrypoint

| Task | Entrypoint | Inputs and effects |
| --- | --- | --- |
| Rebuild the bundled browser runtime | `./scripts/build-web.sh` | Uses the pinned Rust/bindgen versions; generates `web/pkg`. Pair with a fresh native CLI after runtime changes. |
| Verify the bundled native/Wasm runtime | `node scripts/check-conformance.mjs` | Requires fresh `target/debug/engine` and `web/pkg`; compares complete state. |
| Verify pose modifiers, morph playback and blended events | `node crates/engine_features/examples/verify_animation_expansion.mjs` | Builds matching release native/Wasm examples with pinned bindgen, then compares complete catalogs, snapshots, checkpoints and saved continuations. Writes `target/animation-expansion-conformance/`; no game startup, authored writes or browser/GPU claim. See [animation contracts](../docs/animation-modifiers.md). |
| Exercise agent discovery and guarded authoring | `python3 scripts/check-agent-workflow.py` | Creates an isolated temporary project and uses MCP to inspect, edit, test and export. |
| Verify an independent project | `target/debug/engine test --project examples/engine-lab` | Requires that project's current build; runs its declared scenarios and Rust tests. |
| Verify terrain preparation and gameplay | `node scripts/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY` | Requires a current Engine Lab; retains detached previews, native/Wasm snapshots and save continuations without publishing scene edits. |
| Verify animated tiles | `node crates/engine_features/examples/verify_tile_animation.mjs`, then `node scripts/check-tile-animation-browser.mjs --output NEW_DIRECTORY` | First builds native/Wasm fixtures and compares exact clocks, terrain/frame sampling and saves; writes `target/tile_animation-*.json`. Browser check needs fresh `web/pkg`, uses that native fixture and an ephemeral static server, and captures both GPU backends with pixel checks. No authored writes or audio. |
| Verify platforms and drop-through saves | `node scripts/check-platform-course.mjs NEW_OUTPUT_DIRECTORY` | Requires a current Engine Lab; compares existing authored scenarios and native/Wasm state. |
| Verify 2D shapes, joints and query gameplay | `node crates/engine_physics2d/examples/verify_physics2d.mjs`, then `node scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` | Shared release native/Wasm proof, followed by the current compiled Engine Lab course and saved continuation. Neither establishes browser rendering. See [mechanisms](../docs/mechanics2d.md). |
| Verify world-XY grid navigation | `node crates/engine_features/examples/verify_navigation2d.mjs`, then `node crates/engine_physics2d/examples/verify_physics2d.mjs` | Builds matching native/Wasm examples; compares bounded clearance, routes, source/policy hashes and exact checkpoints, followed by physical follower/one-shot motor continuation. Writes generated evidence under `target/`; no authored writes or browser/audio access. See [routing](../docs/navigation2d.md) and [following](../docs/navigation2d-following.md). |
| Verify agent-authored 2D navigation in a new game | `python3 scripts/check-navigation2d-project.py --keep --output NEW_DIRECTORY` | Requires a fresh native CLI plus pinned Rust/Wasm/bindgen and Node. Creates a private scaffolded project, builds matching native/Wasm once, authors through guarded public operations, rejects stale guards, checks typed movement behavior and exact saved continuation. Retains evidence; `--keep` retains the successful project, and failures always retain it. No server, browser or audio. |
| Draft or regenerate the terrain example | `python3 scripts/prepare-terrain-course.py --replace` | Prepares an existing destination without publishing; imports its atlas and retains the draft/requests. Add `--publish` to write the scene through a guarded transaction. |
| Draft or regenerate the platform example | `python3 scripts/prepare-platform-course.py` | Writes a scratch draft. `--publish` enables a guarded scene write; an existing destination also requires `--replace`. |
| Draft or regenerate the mechanisms example | `python3 scripts/prepare-mechanics-course.py --replace` | Requires a current Engine Lab; imports the procedural atlas, obtains Rust tile projection and retains a scratch scene/request. Add `--publish` for complete guarded scene validation/publication. |
| Generate source artwork | `content2d_assets.py`, `terrain_assets.py`, `mechanics_assets.py`, `audio_assets.py` | Imported helper modules produce original atlas/audio bytes. Authoring scripts import assets and publish references through public operations. |
| Check host/editor behavior | `npm run test:host` | Runs the ordered Node harnesses listed in `check-host.mjs`, with a fresh process for each and a stop on the first failure; mock-device checks do not establish real browser rendering or audio output. |

The `check-*` prefix means verification, not universally read-only behavior:
some checks create temporary projects, export packages or exercise mutations in
isolated fixtures. Read a script's header and options before running it against
a project. Browser checks additionally need a real browser; their screenshots
and backend reports are distinct from headless simulation evidence.

`npm run format:check` checks Rust, browser source and JavaScript helpers,
including nested `scripts/fixtures/` and `scripts/campaign-evaluation/` modules.
`npm run format` applies the same formatting rules. The quoted globs are expanded
by pinned Prettier, so coverage does not depend on the caller's shell.

The host suite is intentionally an explicit list rather than every `check-*`
script: other checks may need compiled projects, a browser or export directories.
Run an individual harness directly, for example
`node scripts/check-ui-widgets-host.mjs`, while working on its subsystem.

## Keep evidence and authoring separate

- `test-results/` holds ignored local evidence. Many checks require a new output
  directory so an earlier failure or capture cannot be overwritten.
- `.engine/scratch/` holds drafts and exact prepared requests. A draft is not a
  published scene. Preserve the original guards and request ID on an uncertain
  retry; a confirmed conflict requires inspecting and reconsidering the edit.
- Authored `scenes/`, `prefabs/` and asset recipes belong to the public project
  operations. Source artwork belongs to the example's `content/` directory;
  `assets/` contains the imported content-addressed bytes.
- `web/pkg`, `target`, `.engine/builds` and exports are generated outputs. Fix
  their source and rebuild; do not patch a generated copy.
- `docs/*acceptance*.json` records the scope and locations of prior evidence.
  It does not mean that an old build or screenshot verifies the current source.

Check scenario `result.passed`, not only the transport's `ok`. Compare complete
native/Wasm state without rounding. For restore checks, keep an uninterrupted
reference as well as the restored runtime; comparing two restored copies does
not establish continuation equivalence.

The terrain authoring example keeps semantic brushes, scene framing, request
recording and guarded publication in named functions. Keep new scripts similarly
direct: orchestration belongs here, while reusable validation, simulation and
authoring decisions belong in Rust.

Draft terrain/mechanisms artwork is staged in a temporary visible project directory because
public asset imports reject hidden paths. The script removes that directory
before observing query guards; the imported asset and scratch evidence remain.
Draft mode never replaces the authored source artwork or publishes a scene.

## Isolated renderer capability fixture

`python3 scripts/serve-render-capabilities.py --port UNUSED_PORT --web web` serves
`fixtures/render-capabilities.html` and the current generated web package read-only.
It does not compile, start a browser, run game startup or write authored content.
Open the printed URL through browser UI, then exercise both `backend=webgpu` and
`backend=webgl`. Controls expose local shadows, UV1/UV transforms, occlusion, morphs,
distance LOD and shared geometry instances. Visible observations compare the entire
isolated state before and after draw/pick. [Renderer contracts](../docs/render-capabilities.md)
state limits and focused checks. Retain screenshots/readouts under `test-results/`
with the build identity; those observations do not verify later builds.

The same server exposes `/ui-text-capabilities.html`. Its Wide, Narrow and Narrow
scrolled controls exercise measured rich text, grid columns, intrinsic heights and
truncation through the real shared DOM host. It loads the bundled regular/italic
FontFaces, compares painted fragment advance widths with Rust (0.1 CSS pixel
device tolerance), and checks complete state remains unchanged. This tolerance is
only a browser painting observation; native/Wasm reports are compared exactly by
`node crates/engine_features/examples/verify_ui_text.mjs`, which builds its engine-only
fixture and writes `target/ui-text-conformance`. `scripts/check-ui-text-host.mjs`
covers font device failures, cancellation, literal spans and retained DOM nodes
with controlled mocks; it is included in `npm run test:host`.

`node crates/engine_runtime/examples/verify_scene_layers.mjs` compares exact native/Wasm composed-world snapshots and solver checkpoints, including additive floor contacts, unload persistence, save continuation and travel. It uses independent engine contracts and writes evidence under `target/scene-layers-conformance`.

The fixture server also exposes `/world-layers.html?backend=webgpu` and
`?backend=webgl`. Its run control admits an additive floor, checks shared physical
contacts, saves/restores exact state, unloads/reloads, and travels with a persistent
entity while verifying the source stays frozen during candidate preparation.

`node crates/engine_physics/examples/verify_geometry_queries.mjs` compares complete native/Wasm hull/compound simulation and filtered query observations. `node crates/engine_physics/examples/verify_navigation_advanced.mjs` compares traversal, obstacle and crowd state including midair checkpoint continuation. See the bounded [3D collision](../docs/physics3d-geometry.md) and [navigation](../docs/navigation.md) contracts.

## Scene sequence verification

`node crates/engine_features/examples/verify_sequence.mjs` compares complete native/Wasm
catalogs, snapshots, checkpoints, control results and isolated previews. Its shared
trail-cue fixture includes all five controls, seek ordering, pending entry and
paused/draining continuation. After a matching CLI/Wasm build, serve `scripts/serve-render-capabilities.py --port 4192 --web web`
and open `/sequence-capabilities.html?backend=webgpu` (then `backend=webgl`) using
the supported browser tools. The engine-only fixture checks 2D/3D property pixel
changes, DOM UI, cue intent, ownership rejection and saved continuation. It creates
no audio device and does not write a project. Native tests alone are not GPU proof.

## Prefab composition verification

`node crates/engine_features/examples/verify_prefab_composition.mjs` compares the
complete native/Wasm resolution, provenance, parameter updates, snapshots and saved
continuation of nested 2D/3D variants. It writes the generated browser input to
`target/prefab-composition-native.json`; regenerate it after source changes.
After matching CLI/Wasm builds, use the same read-only server on a task-owned port
and open `/prefab-capabilities.html?backend=webgpu` and `backend=webgl` with the
supported browser tools. The fixture checks actual parameter-driven pixel changes,
stable entity IDs, one owning anchor, explicit override precedence and read-only
rendering through the existing editor admission path. It creates no audio device.
See [composition contracts](../docs/prefab-composition.md); the browser checks do
not establish authoring guards or runtime continuation, which have separate tests.

## Behaviors, UI controls and 2D lighting

`node crates/engine_features/examples/verify_behavior.mjs` compares complete
native/Wasm behavior catalogs, state machines and checkpoint continuation.
`node crates/engine_runtime/examples/verify_behavior_integrations.mjs` compares
movement requests, physics interaction and animation observations plus saved
continuation with a fresh native/Wasm engine-only fixture. Both helpers compile
their sources and write comparison artifacts under `target/`.
`node crates/engine_features/examples/verify_ui_widgets.mjs` checks typed control
messages, locale resolution and saved values. `node crates/engine_core/examples/verify_lighting2d.mjs`
checks exact lighting component/presentation transport and saved continuation;
it does not establish GPU results.

After matching native CLI/Wasm builds, the read-only fixture server exposes
`/lighting2d-capabilities.html?backend=webgpu` and `?backend=webgl`. Its comparisons
exercise actual lit/occluded pixels, masks/layers, parent transforms, legacy
unlit content and read-only rendering. Use task-owned ports; port 4180 remains
reserved. The [UI controls guide](../docs/ui-controls.md) defines the real DOM
fixture and input checks. Retain new reports under an unused `test-results/`
directory; earlier screenshots do not verify a later build.

## Trails and ribbon effects

`node crates/engine_features/examples/verify_trails.mjs` builds the native/Wasm
trail fixture and compares complete snapshots, catalogs, source-bound histories,
render strips and saved continuation. It also checks the shared isolated preview
stimulus; JavaScript does not duplicate its simulation. Outputs are generated
under `target/` and must be regenerated after simulation changes.

After fresh native CLI and Wasm builds, regenerate the verifier output above, then use
`node scripts/check-trails-browser.mjs --output test-results/NEW-TRAIL-RUN` for
real WebGPU and WebGL ribbon pixels, ordering and immutable draw checks. It also
compares sequence-controlled live and isolated-preview phases to Rust observations,
checks visible pause/break/drain/restart behavior, and restores both game saves and
same-owner preview checkpoints. The helper serves only static fixtures on an ephemeral loopback port, never port 4180, and
opens no audio device. See [trails](../docs/trails.md) for geometry and preview bounds.
