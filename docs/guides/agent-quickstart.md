# Agent quickstart

For a game edit, identify the application, choose an existing regression scenario,
then make the change. For an engine change, start with the [contributor instructions](../../AGENTS.md)
and the [code map](../../ARCHITECTURE.md). To start a game from scratch, use the
[independent project template](../../README.md#create-an-independent-game) or
genre starter templates via `kiln new --template game|3d-action|2d-horde|2d-tactics`
(each configured with `opt-level = 3` / thin LTO release profiles, unused
physics solver stripping, and a passing 5-pillar `kiln health` baseline out of
the box).

## Find the right application

Run these commands from the SDK checkout. The example uses Kinetic Workshop.
For your own game, set `PROJECT` to its absolute directory and use the entry scene
from its `engine.toml`. Read its project instructions and check `git status --short`
before editing.

```sh
KILN="$PWD/target/debug/kiln"   # legacy `engine` binary alias also remains supported
PROJECT="$PWD/examples/workshop-game"
SCENE=scenes/main.scene.json

# One-shot zero-compile AI onboarding snapshot (manifest, bounded entry scene entities, perf readiness, next commands):
"$KILN" context --project "$PROJECT" --compact
# Single-call zero-build bootstrap (manifest, build status, scenes, test_suite, counts):
"$KILN" --compact project --project "$PROJECT" --summary
# Or inspect a specific scene without compiling:
"$KILN" --compact inspect --source-only --summary --project "$PROJECT" "$SCENE"
```

Build a missing CLI with `cargo build -p engine_cli --locked -j2`. Use `--compact`
for single-line JSON with bounded evidence on `scenario`, `feedback` and `test`.
The flag works before or after these commands. Use `--compact-json` anywhere
or `ENGINE_CLI_COMPACT=1` for single-line formatting alone. For a project overview, run
`kiln context --project "$PROJECT" --compact` (optional `--scene <REL_PATH>`
override and `--max-entities N`, default `64`; also MCP `kiln_project_context`
with `scene_path` / `max_entities` in `1..=256`, and HTTP `GET /api/context` via
`ProjectApi.context` in `web/project-api.js`) to read `engine.toml` metadata,
discovered multi-scene paths (`project.scenes` & `project.scenes_truncated`), a
bounded scene entity/script directory, static `performance_readiness`, and
ready-to-run next-step commands in one zero-compile call. `project --summary` (also MCP `kiln_project {"summary":true}`
and HTTP `GET /api/project?summary=true`) returns manifest metadata, `build`,
`scenes`, `test_suite`, and asset/prefab counts in one zero-build call; use
`build-status` or `test-suite` (MCP `kiln_test_suite`, HTTP `GET /api/test-suite`)
when you only need one slice. On `inspect`, pass `--summary` for guards plus a
compact entity directory, or `--entity-id UUID` to filter specific entities.
Summary mode keeps startup errors and lists excluded runtime data under
`omitted_runtime`. Drop `--summary` to see the catalog and schedule. Use
`--source-only` to skip game startup altogether.

*(Note: MCP exposes canonical `kiln_*` tool names in `tools/list`; shorthand aliases `kiln_context`, `kiln_health`, `kiln_find`, and `kiln_budget` plus all legacy `engine_*` tool names remain accepted on `tools/call`.)*

| Read this result | Use it for |
| --- | --- |
| `build-status` → `invalidation`, `rebuild_plan` | See which inputs changed and whether the next operation needs a build. |
| `test-suite` → `cases[].path` | Pick a declared scenario that exercises the edit. Relative `--request` paths resolve from the current working directory first and fall back to `--project`. |
| `inspect` → `document_revision`, `validation_catalog`, `registry_validation.status` | Observe authored values and stable entity UUIDs. A stale or missing build returns a source revision with a null catalog. Build and inspect again before preparing a guarded edit; reconsider any source changes. |

For native feedback you can go straight to the scenario. For fast native-only
iteration (skipping Wasm compilation and `wasm-bindgen`), run
`"$KILN" build --project "$PROJECT" --profile dev --native-only` (also MCP
`kiln_build {"profile":"dev","native_only":true}` and HTTP `POST /api/build`).
For registry discovery, queries, browser preview, or publishing a paired build,
run `"$KILN" build --project "$PROJECT" --profile dev` (without `--native-only`).
Ordinary `inspect`, `project`, `scenario` and `test` may build implicitly.
`simulate`, `scenario` and `test` run the native application only: they reuse a
current paired build, accept a native-only one, and build native-only when no
matching `wasm-bindgen` is installed. For
repeated status checks use `build-status`. [Application selection and build effects](agent-workflows.md#find-the-right-application)

Keep editable scenes as project files. Rust tests and scenario recorders can load
them from disk with the game's component registry. An `include_str!` or
`include_bytes!` in game code makes each edit to that scene a compiled input and
can invalidate saves tied to the old simulation identity.
[Signal Run's test loader](../../examples/action-game/game/test_support/scene.rs)

## Check feature availability

Implementation status describes the SDK. The game's
Rust factory selects the plugins and contracts that `discover` can return. For
example, a game using BigNum must register `enable_big_numbers()`. The following
request searches the selected registry without running startup:

```sh
printf '%s\n' '{"operation":"list","kind":"component","search":"sprite"}' | \
  "$KILN" --compact discover --project "$PROJECT" --request -
# Or pass inline JSON directly without a scratch file:
"$KILN" --compact discover --project "$PROJECT" --request-json '{"operation":"list","kind":"component","search":"sprite"}'
```

All `--request` commands accept a JSON file path, `-` for stdin, or inline JSON
via `--request-json`. For MCP clients, `kiln mcp --project "$PROJECT" --web web`
serves the 19-tool Core MCP surface (`<12 KiB`, preserving the full `kiln_discover`
schema and including `kiln_see`, `kiln_playtest`, `kiln_branch`, and `kiln_why`) by default; pass
`--all-tools` to list all 70+ compact tools (`<30 KiB`) or `--full-schemas` for full
uncompacted schemas on `tools/list`. Every `kiln_*` and legacy `engine_*` tool remains
directly callable via `tools/call`, and invalid calls report all missing/unknown/invalid
fields together with a copy-paste-ready `working_example`.

Use the returned name and `catalog_revision` in an `operation:"get"` or batched
`operation:"get_many"` (1–16 items) request, and pass `"include_metadata":false`
on `discover` or `query` to omit static `limits`/`coverage` prose. Unknown
declaration names in `discover` and unregistered component filters in `query`
return deterministic near-match `suggestions` in error details. Use
`kind:"operation"` for a command's request schema (including `feedback`,
`feedback-batch`, and `prefab.<op>`). A component descriptor may
describe fields in prose. Keep the original revision and cursor when paging.
Legacy `schema` selects the custom application from its working directory.
[Discovery requests and response shapes](discovery.md)

## Discover, edit, check

- **Gameplay rule:** edit the game's Rust crate. Register typed state, actions
  and ordered systems there. Run the scenario below for fast feedback.
- **Quick single-field scene edit:** run `kiln set --project "$PROJECT" [--scene "$SCENE"] --entity UUID_OR_LABEL --component KIND [--pointer /field] --value JSON [--dry-run] --compact` (or MCP `kiln_set`), which inspects the current revision/expected value automatically and commits through guarded atomic `apply`.
- **Multi-operation scene or content edit:** inspect the scene or [query across documents](project-query.md).
  Use stable UUIDs. Prepare against the observed revision, catalog and complete
  read set, including unchanged dependencies. Preflight a candidate with
  `apply --dry-run` (or `"params":{"dry_run":true,...}` via MCP/HTTP) to validate
  guards, operations, schemas and assets with zero disk writes, then publish one
  scene with `apply` or coordinated edits with `transact`. Both non-dry-run
  operations write to the project. Compare two scene files concisely without
  dumping full JSON via `kiln scene-diff --from A.scene.json --to B.scene.json --compact`
  (or MCP `kiln_scene_diff`).
  [Runnable edit and undo example](agent-workflows.md#create-inspect-edit-verify-undo)
- **Candidate requiring tests before publication:** run the declared suite against
  the prepared change, then publish the exact tested writes. Retry an uncertain
  mutation with the same request ID and payload. After a confirmed conflict,
  inspect the new state and reconsider the edit. [Change plans](changes.md)

## Choose the smallest useful check

For Workshop's launch rule, run this from the same shell. In another game,
replace the request with a path from its declared suite.

```sh
"$KILN" feedback --project "$PROJECT" --request "$PROJECT/tests/launch.scenario.json" --compact
```

Read `result.passed` for the outcome and `result.failure_summary` for failures.
For a failed assertion in a project file, `result.next.why` can supply an
argument array for tracing the value to its last writer. For example, run
`kiln why --project examples/scripted-arcade --scenario tests/hazard_loss.scenario.json --pointer /resources/engine.script_state@1/globals/hp --compact`.
Native feedback leaves the selected browser build in place.

To see extra fields, set `"response":{"mode":"compact","paths":["/tick","/fault"]}`
in the scenario and check `response.truncated`. Use `"response":{"mode":"full"}`
for complete snapshots and saves. See [response selection](scenario-feedback.md).

| What you need to know | Next operation |
| --- | --- |
| Need an instant one-shot AI onboarding snapshot of a project? | Run zero-compile `kiln context --project "$PROJECT" --compact` (`<10 ms`, optional `--scene <PATH>` & `--max-entities N`), MCP `kiln_project_context` (`scene_path`, `max_entities`), or HTTP `GET /api/context` (`ProjectApi.context` in `web/project-api.js`) for manifest metadata, discovered `project.scenes` (`scenes_truncated`), bounded scene entities & scripts, `performance_readiness`, and next-step commands. |
| Want to iterate without compiling game code? | Scaffold a `runtime = "scripted"` project with `kiln new ../my-scripted-game --scripted` or inspect [Prism Dash](../../examples/scripted-arcade/README.md). Run `feedback`, `test`, `playtest` and `why` directly. Use `kiln play --target web` with a matching browser package. Native play can build the shared desktop player. |
| Need to visually inspect framing, HUD overlaps, or black frames without a GPU? | Run `kiln see --project examples/scripted-arcade --tick 30 --software --compact` (or MCP `kiln_see`) for structured 2D/3D screen boxes, HUD overlap warnings, `image_health` 4×4 luminance grid, and optional offscreen PNG output with automatic software `wgpu` fallback. |
| Want to measure game feel, pacing, reachability, and skill differentiation automatically? | Run `kiln playtest --project examples/scripted-arcade --runs 8 --max-ticks 120 --policy compare --compact` (or MCP `kiln_playtest`) for parallel deterministic bot runs reporting win/loss/pacing stats, unreachable areas, action entropy, dominant-strategy warnings, and reproducible outlier seeds. |
| What controls and game state can I observe? | `kiln context --project "$PROJECT" --compact` shows entry-scene bindings, explicit roles and script state pointers. `kiln discover --project "$PROJECT" --kind action` lists registered controls. |
| Would a different move have helped? | [Compare moves from one checkpoint](playtest-recording.md#compare-moves-from-one-checkpoint) using `kiln branch` or `kiln_branch`. Inspect the input format with `kiln discover --name branch`. |
| Need to know why a component field or resource has its value at tick `T`? | Run `kiln why --project examples/scripted-arcade --scenario tests/playthrough.scenario.json --pointer /resources/engine.script_state@1/globals/score --compact` (or MCP `kiln_why` / debugger `explain`) for retroactive walkback and multi-hop causal provenance (exact writer system/script, inputs, and upstream chain). |
| Want to change one component field (or replace/add a component) without hand-crafting an `apply` envelope? | Run `kiln set --project "$PROJECT" [--scene <PATH>] --entity <UUID-or-label> --component <KIND> [--pointer </field>] --value <JSON> [--dry-run] --compact` (or MCP `kiln_set`) to inspect guards automatically and commit through atomic `apply`. |
| Want zero-compile validation of every `engine.script@1` across all scenes? | Run `kiln script-check --project "$PROJECT" --all-scenes --compact` (or MCP `kiln_script_check` / HTTP `POST /api/script-check` with `"all_scenes": true`, `ProjectApi.scriptCheckAllScenes`, or Studio's one-click **Check All Scenes** button `#script-check-all-btn`) to syntax-check and dry-run every discovered scene's scripts in one pass. |
| Need to locate entities by label or component across scenes without compiling? | Run `kiln find --project "$PROJECT" [--label <SUBSTR>] [--component <KIND>] [--scene <REL_PATH>] [--limit <1..=256>] --compact` (also MCP `kiln_find_entities`, HTTP `GET /api/find` via `ProjectApi.findEntities`, and Studio's `Ctrl+K` Cross-Scene Quick-Search in `web/entity-search-ui.js`) for bounded, deterministic cross-scene entity discovery. |
| Need a zero-compile scene parent/child hierarchy tree with component tags? | Run `kiln scene-tree --project "$PROJECT" [--scene <REL_PATH>] [--max-depth <1..=32>] [--max-nodes <1..=512>] --compact` (also MCP `kiln_scene_tree` and HTTP `GET /api/scene-tree` via `ProjectApi.sceneTree` in `web/project-api.js`) for cycle-safe, bounded hierarchy topology. |
| Need a zero-compile check for missing/orphan assets and disk size breakdown? | Run `kiln asset-audit --project "$PROJECT" [--top <1..=50>] --compact` (also MCP `kiln_asset_audit` and HTTP `GET /api/asset-audit` via `ProjectApi.assetAudit` in `web/project-api.js`) to inspect missing references, orphan asset bytes, extension totals, and largest assets. |
| Want one zero-compile 5-pillar pass/fail health gate (scenes, scripts, assets, perf & scene budgets)? | Run `kiln health --project "$PROJECT" [--dry-run-ticks <0..=120>] --compact` (also MCP `kiln_project_health`, HTTP `GET /api/health` via `ProjectApi.health`, and live inside Kiln Studio's Perf/Health popover `#perf-audit-health` in `web/perf-audit-ui.js`, including Pillar #1 full built-in component validation, Pillar #5 `health.budget` warnings and exceeded-limit alerts, one-click `#perf-audit-autofix-btn` via `POST /api/perf-fix`, and collapsible `#perf-audit-tree` / `#perf-audit-budget` / `#perf-audit-assets` quick-inspect panels). |
| Need zero-compile validation of every built-in `engine.*@1` component across project scenes? | Run `kiln validate-scenes [--project "$PROJECT"] [--scene <REL_PATH>] [--compact]` (also MCP `kiln_validate_scenes`) to validate every built-in component payload against the authoritative `ComponentRegistry` while cleanly skipping game-specific custom components. |
| Want to benchmark Kiln's zero-compile AI agent CLI payload sizes and latency? | Run `python scripts/check-agent-ergonomics.py [--kiln <PATH>] [--json]` (or `--self-test` in `<0.1s` with zero subprocesses) to measure all 8 `--compact` zero-compile commands (`context`, `health`, `scene-tree`, `budget`, `asset-audit`, `validate-scenes`, `find`, `schema`) against per-command (`16 KiB`), full-loop (`64 KiB`), and latency ceilings. |
| Want a zero-compile check against GPU/runtime scene resource limits? | Run `kiln budget --project "$PROJECT" [--scene <REL_PATH>] --compact` (also MCP `kiln_scene_budget` and HTTP `GET /api/budget` via `ProjectApi.budget` in `web/project-api.js`) to audit local lights (`16`), local shadow faces (`12`), scripts (`256`), render views (`4`), post effects (`4`), and scene complexity counts. |
| Need an instant zero-compile schema lookup for any built-in `engine.*@1` component? | Run `kiln schema [--component <KIND>] [--filter <SUBSTR>] [--compact]` (no `--project` required; also MCP `kiln_component_schema` and HTTP `GET /api/schema` via `ProjectApi.schema` in `web/project-api.js`) to list built-in component kinds or inspect authoritative JSON schemas with fuzzy typo suggestions on unknown kinds. |
| What changed between two authored scene files? | `kiln scene-diff --from A.scene.json --to B.scene.json --compact` (MCP `kiln_scene_diff`) returns a deterministic compact `summary` plus sorted `entities_added`, `entities_removed`, and `entities_modified` with bounded JSON pointer diffs (`path`/`from`/`to`). |
| Did two rendered PNG captures differ, and where? | `kiln image-diff --from A.png --to B.png` (MCP `kiln_image_diff`; optional `--channel-tolerance`, `--max-diff-percent`, `--heatmap OUT.png`, `--compact`) reports `matched`, `dimensions_match`, `changed_pixels`, `changed_percent`, `max_channel_delta`, `mean_abs_error`, `psnr_db`, tight `changed_bounds { x, y, width, height }`, and an optional diff heatmap PNG. |
| How much ECS parallelism does the registered schedule achieve? | Inspect the additive `StagePlan` schedule telemetry in `profile` / `inspect` output (total waves, parallel wave count, max wave width, per-wave system names, and access conflict pairs preventing concurrency). |
| Did a target or authored asset fail validation? | `kiln doctor --project "$PROJECT" --target web` (add `--scene "$SCENE"` to scope scenes or `--compact` to deduplicate per-stage remediations). Read `findings`, blocked coverage, and non-blocking `observations.performance_readiness`. [Diagnostics](project-doctor.md) |
| Are desktop/Wasm release profiles and physics stripping tuned? | Run instant zero-compile `kiln doctor --perf-only --project "$PROJECT"` (`<10 ms`, `--compact`-compatible), MCP `kiln_perf_audit`, or HTTP `GET /api/perf-audit` (`ProjectApi.perfAudit` in `web/project-api.js`) for actionable `ok` / `advisory` checks on `[profile.release]` (`opt-level = 3`, `lto`, `strip`), `[profile.wasm-release]`, and `engine.toml` `[build]` `physics2d`/`physics3d`. To apply the missing `[profile.release]` / `[profile.wasm-release]` profile advisories automatically with TOML validation and dry-run preview, run `kiln doctor --project "$PROJECT" --fix` (or standalone `kiln perf-fix --project "$PROJECT" [--dry-run] [--compact]`, MCP `kiln_perf_fix`, HTTP `POST /api/perf-fix` via `ProjectApi.perfFix`, or Studio's one-click **Auto-Fix Perf** button `#perf-audit-autofix-btn`). |
| Did several cases pass, or does the next scene edit work? | Use a [feedback batch](native-feedback.md#check-a-batch-with-one-build) (with `"compact_passing":true`) for multiple cases and a [feedback session](native-feedback.md#check-successive-scene-edits) for successive edits. |
| Can I wire a new Rust contract or check the HUD before compiling Wasm? | Use [native authoring](native-authoring.md) for guarded edits and layout batches. Pass `entity_ids` (up to 256) or `diagnostics_only:true` on `ui-layout` / `ui_layout_batch` to scope resolved boxes while preserving revisions and diagnostics. Use [scenario UI observations](scenario-feedback.md#observe-live-ui-at-input-boundaries) for bound text, geometry and interaction. |
| What does the state look like? | Add [`--capture-ui DIR`](native-feedback-capture.md) to `feedback` for screenshots of the scenario's UI observations. Use [scene capture](scene-capture.md) for an engine-only fixture. |
| Has a character landed or the mission finished? | [Read one component](game-verification.md#reading-one-live-component) by entity UUID and registered name, or [one resource](game-verification.md#reading-one-live-resource) by name. From CLI/MCP, pass `--paths` and `--no-checkpoint` on `simulate` (`kiln_simulate`) or use `operation:"read"` on `kiln_debug` to read selected pointers plus `state_hash` without full snapshots. Keep full snapshots for parity checks. |
| Do native and Wasm agree? | Run `kiln verify --mode iteration` for the declared suite, authored UI, exact state and saves. |
| Do the already-built release runtimes agree? | From the SDK run [`node scripts/verify-simulation.mjs --current-release --project "$PROJECT" --output NEW_DIR --gzip-snapshots`](game-verification.md#replay-the-selected-release). It checks the selected release without compiling. |
| Can Kiln suggest gameplay rules and check each edit? | Use [the gameplay loop](gameplay-loop.md) to inspect suggestions, watch affected cases and preview a verified repair. |
| What did the player see when a rule failed? | [Inspect the original frames](visual-verification.md) in Studio or use `kiln_loop` with `operation: "frame"` for each PNG. Review matched frames before approving a visible repair. |
| Did all native regression cases pass? | Run `kiln test --project "$PROJECT" --compact` for Rust tests, assertion details and save continuation verdicts across the [declared suite](game-verification.md#complete-declared-suite), or `kiln test --project "$PROJECT" --rust-target NAME` (MCP `kiln_test`) to run one Cargo integration test target. Native-only builds (`--native-only`) and `feedback --batch` (up to 500 cases / 1,000,000 ticks locally) skip `wasm-bindgen`. Full `verify` and Wasm targets require it. |
| Can someone play the build? | `kiln play --project "$PROJECT" --profile dev` opens a native desktop window (verified on macOS Metal and Windows DX12). Use `--target web --no-open` for a standalone browser URL. Scene-only projects also require `--scene`. [Standalone play](../../README.md#play-without-the-editor) |
| Which 2D batching, rich UI, and host storage primitives exist? | Discover `engine.sprite_batches@1` (instanced 2D sprite batches), `UiWorldAnchor.position`, per-span `UiTextSpan.binding`, layered `UiImage.overlays`, and `host.save`/`host.write_document` where registered by the game crate. Games can also close the desktop player or switch fullscreen with [`host.quit`/`host.fullscreen`](native-player.md#game-raised-desktop-host-requests). |
| Can I iterate gameplay rules without recompiling Rust? | Opt into `engine_features::RulesPlugin` (`engine.rules@1` / `engine.rules_state@1`) for bounded, deterministic, checkpoint-safe triggers (`Always`/`Once`/`EveryTicks`/`OnSignal`/`OnAction`), flag/stat conditions, cooldowns, and scene effects that hot-reload live (`F6`). |
| Is a package ready? | Run full `kiln verify` on the intended target and inspect `coverage` and `full_acceptance`. [Target checks](game-verification.md#target-selection) |

For iteration, choose a fresh output path on each run:

```sh
"$KILN" verify --project "$PROJECT" --mode iteration --output "$PROJECT/.engine/evidence/iteration-01"
```

### Read failure evidence

For `verify`, start with the failed stage and its first finding. For a single
`feedback` request, read `result.scenario.assertions[]` for failed
rows with `path`, `expected` and `actual`. Also check `result.scenario.fault`
and any requested save continuation.
For nested failures, follow `details.stage_report` and its causes.
After editing, run the focused command in the finding's `remediation.reruns` when
present. Rerun iteration verification to check the full suite and parity.
[Verifier reports](game-verification.md) · [Other failure types](agent-workflows.md#read-failure-evidence)

## Keep iteration bounded

Keep game code, scenes, scenarios and reusable helpers in tracked source. Put
draft requests in `.engine/scratch/`, project reports in `.engine/evidence/` and
repository fixture evidence in ignored `test-results/`. Use one private Cargo
cache per game. Project builds default to two jobs. Disposable builds require
at least 12 GiB free. For a 3D-only game, [solver selection](../architecture/build-identities.md#omit-2d-physics-from-a-3d-game)
covers the manifest, wrapper dependencies and checkpoint identity.

If a scene edit recompiles Rust, check whether a test embeds the authored JSON.
[Scene and HUD iteration](native-feedback.md#keep-scene-and-hud-edits-fast) ·
[Storage and cleanup](build-storage.md)

## Task references

| Task | Guide |
| --- | --- |
| <a id="connect-through-mcp"></a>Connect an MCP client | [Startup sequence and tool schemas](agent-workflows.md#connect-through-mcp) |
| <a id="import-prepare-verify"></a>Import assets and wire a playable character | [Asset pipeline](../reference/asset-pipeline.md) (`result.asset_id`), [character](controllable-character.md), [interaction](interaction-recipe.md), [objectives](objective-game-flow.md) |
| <a id="repair-an-existing-project"></a>Repair an existing project | [Target diagnostics](project-doctor.md) and [verification findings](game-verification.md) |
| <a id="query-authored-sources-before-a-compound-edit"></a>Find entities or asset consumers | [Guarded project queries](project-query.md) |
| <a id="test-a-candidate-before-publishing"></a>Evaluate a candidate | [Declared regression suites and guarded publication](changes.md) |
| <a id="create-inspect-edit-verify-undo"></a>Create, edit and undo | [Executable transaction walkthrough](agent-workflows.md#create-inspect-edit-verify-undo) |
| <a id="named-actions-and-assertions"></a>Write an input regression | [Actions and assertions](agent-workflows.md#named-actions-and-assertions), [device samples](scenario-inputs.md) |
| <a id="compatibility-inputs-and-evidence"></a>Work with the bundled arena | [Compatibility inputs](agent-workflows.md#compatibility-inputs-and-evidence), [arena isolation](../architecture/arena-isolation.md) |
| <a id="browser-observations"></a>Inspect a browser game | [Runtime state and sampled presentation](agent-workflows.md#browser-observations) |
| <a id="independent-projects-and-builds"></a>Select or build an application | [Build profiles, implicit builds and cache reuse](agent-workflows.md#independent-projects-and-builds) |
| <a id="reusable-content"></a>Compose reusable content | [Prefabs, characters and tiles](agent-workflows.md#reusable-content), timed switch and gate |
| <a id="consistent-player-controls"></a>Wire pause, resume and saves | [Player controls](../architecture/player-controls.md), [cross-version progress](../architecture/progress-saves.md) |
| <a id="platform-services"></a>Inspect a platform integration | [Platform catalog, bindings and mock simulation](../architecture/platform-services.md#agent-discovery) |
| <a id="verify-the-intended-player"></a>Verify a shipping target | [Web and native macOS acceptance](game-verification.md#target-selection) |
| <a id="repair-a-reported-playtest"></a>Reproduce a reported bug | [Playtest recording and promotion](playtest-recording.md) |
| <a id="reliable-iteration-and-bug-evidence"></a>Collect evidence for a handoff | [Identities, captures and seeds](agent-workflows.md#reliable-iteration-and-bug-evidence) |
| <a id="select-only-the-needed-feature-systems"></a>Choose a smaller plugin set | [UI, input, property targets, tweens and audio](../architecture/feature-bundles.md) |
