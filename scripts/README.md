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
| Exercise agent discovery and guarded authoring | `python3 scripts/check-agent-workflow.py` | Creates an isolated temporary project and uses MCP to inspect, edit, test and export. |
| Verify an independent project | `target/debug/engine test --project examples/engine-lab` | Requires that project's current build; runs its declared scenarios and Rust tests. |
| Verify terrain preparation and gameplay | `node scripts/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY` | Requires a current Engine Lab; retains detached previews, native/Wasm snapshots and save continuations without publishing scene edits. |
| Verify platforms and drop-through saves | `node scripts/check-platform-course.mjs NEW_OUTPUT_DIRECTORY` | Requires a current Engine Lab; compares existing authored scenarios and native/Wasm state. |
| Verify 2D shapes, joints and query gameplay | `node crates/engine_physics2d/examples/verify_physics2d.mjs`, then `node scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` | Shared release native/Wasm proof, followed by the current compiled Engine Lab course and saved continuation. Neither establishes browser rendering. See [mechanisms](../docs/mechanics2d.md). |
| Draft or regenerate the terrain example | `python3 scripts/prepare-terrain-course.py --replace` | Prepares an existing destination without publishing; imports its atlas and retains the draft/requests. Add `--publish` to write the scene through a guarded transaction. |
| Draft or regenerate the platform example | `python3 scripts/prepare-platform-course.py` | Writes a scratch draft. `--publish` enables a guarded scene write; an existing destination also requires `--replace`. |
| Draft or regenerate the mechanisms example | `python3 scripts/prepare-mechanics-course.py --replace` | Requires a current Engine Lab; imports the procedural atlas, obtains Rust tile projection and retains a scratch scene/request. Add `--publish` for complete guarded scene validation/publication. |
| Generate source artwork | `content2d_assets.py`, `terrain_assets.py`, `mechanics_assets.py`, `audio_assets.py` | Imported helper modules produce original atlas/audio bytes. Authoring scripts import assets and publish references through public operations. |
| Check host/editor behavior | `npm run test:host` | Runs the selected Node harnesses listed in `package.json`; mock-device checks do not establish real browser rendering or audio output. |

The `check-*` prefix means verification, not universally read-only behavior:
some checks create temporary projects, export packages or exercise mutations in
isolated fixtures. Read a script's header and options before running it against
a project. Browser checks additionally need a real browser; their screenshots
and backend reports are distinct from headless simulation evidence.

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
